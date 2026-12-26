//! The unique table: `cuddTable.c`.
//!
//! Port of CUDD 3.0.0. Copyright (c) 1995-2004, Regents of the University of Colorado. BSD-3-Clause,
//! see `LICENSE-CUDD`.
//!
//! Every variable has a subtable, a hash table of collision chains. A chain ends in the
//! sentinel (node 0, `T = E = NULL`) and is ordered by decreasing `(T, E)`. The handles stand
//! for pointers, so the order is the order of the handles.

use crate::manager::{
    DD_DEFAULT_RESIZE, DD_GC_FRAC_HI, DD_GC_FRAC_LO, DD_GC_FRAC_MIN, DD_MAX_CACHE_TO_SLOTS_RATIO,
    DD_MEM_CHUNK, MAX_NODES, Manager, Node, SIZEOF_NODE, floor_log2,
};
use crate::{Bdd, Error};

/// `DD_P1`.
pub(crate) const DD_P1: u32 = 12_582_917;
/// `DD_P2`.
pub(crate) const DD_P2: u32 = 4_256_249;

/// `ddHash`: the hash function of the unique table.
pub(crate) fn dd_hash(f: u32, g: u32, s: u32) -> usize {
    (f.wrapping_mul(DD_P1).wrapping_add(g).wrapping_mul(DD_P2) >> s) as usize
}

/// The predecessor of an insertion point in a collision chain: `previousP` of the C code.
#[derive(Clone, Copy)]
pub(crate) enum Prev {
    /// The slot `pos` of the hash table.
    Slot(usize),
    /// The `next` field of a node.
    Node(u32),
}

/// The walk down a collision chain that `cuddUniqueInter` and `cuddSwapInPlace` repeat:
/// `while (T < cuddT(looking)) ...; while (T == cuddT(looking) && E < cuddE(looking)) ...`.
/// Returns the predecessor and the node that stopped the walk.
pub(crate) fn find_in_chain(
    nodes: &[Node],
    list: &[u32],
    pos: usize,
    t: u32,
    e: u32,
) -> (Prev, u32) {
    let mut previous = Prev::Slot(pos);
    let mut looking = list[pos];
    while t < nodes[(looking >> 4) as usize].t {
        previous = Prev::Node(looking);
        looking = nodes[(looking >> 4) as usize].next;
    }
    while t == nodes[(looking >> 4) as usize].t && e < nodes[(looking >> 4) as usize].e {
        previous = Prev::Node(looking);
        looking = nodes[(looking >> 4) as usize].next;
    }
    (previous, looking)
}

/// `*previousP = v`.
pub(crate) fn set_prev(nodes: &mut [Node], list: &mut [u32], previous: Prev, v: u32) {
    match previous {
        Prev::Slot(pos) => list[pos] = v,
        Prev::Node(n) => nodes[(n >> 4) as usize].next = v,
    }
}

impl Manager {
    /// `cuddAllocNode`: takes a node from the free list; allocates a chunk when the list is
    /// empty. Fails with `Error::TooManyNodes` when more than `maxLive` nodes are alive.
    pub(crate) fn alloc_node(&mut self) -> Option<u32> {
        if self.next_free == 0 {
            // Check for exceeded limits.
            if self.keys.wrapping_sub(self.dead) > self.max_live {
                self.error_code = Some(Error::TooManyNodes);
                return None;
            }
            if !self.stash || self.memused > self.maxmemhard {
                let _ = self.cudd_garbage_collect(true);
            }
            if self.next_free == 0 {
                if self.memused > self.maxmemhard {
                    self.error_code = Some(Error::MemoryOut);
                    return None;
                }
                // Try to allocate a new block.
                if !self.new_chunk() {
                    self.error_code = Some(Error::MemoryOut);
                    return None;
                }
            }
        }
        self.allocated += 1.0;
        let node = self.next_free;
        self.next_free = self.nodes[(node >> 4) as usize].next;
        Some(node)
    }

    /// The slicing of a new block of `DD_MEM_CHUNK` nodes into a free list, as in
    /// `cuddAllocNode` and `cuddDynamicAllocNode`. Returns false when the handles run out.
    fn new_chunk(&mut self) -> bool {
        if self.nodes.len() + DD_MEM_CHUNK > MAX_NODES {
            return false;
        }
        self.memused += (DD_MEM_CHUNK + 1) * SIZEOF_NODE;
        let start = self.nodes.len();
        for i in 0..DD_MEM_CHUNK {
            let next = if i + 1 < DD_MEM_CHUNK {
                Bdd::of_id(start + i + 1).0
            } else {
                0
            };
            self.nodes.push(Node {
                index: 0,
                rf: 0,
                next,
                t: 0,
                e: 0,
            });
        }
        self.chunks += 1;
        self.next_free = Bdd::of_id(start).0;
        true
    }

    /// `cuddDynamicAllocNode` of `cuddReorder.c`: like `cuddAllocNode`, but without garbage
    /// collection and without the limits, because during reordering there are no dead nodes.
    pub(crate) fn dynamic_alloc_node(&mut self) -> Option<u32> {
        if self.next_free == 0 && !self.new_chunk() {
            self.error_code = Some(Error::MemoryOut);
            return None;
        }
        let node = self.next_free;
        self.next_free = self.nodes[(node >> 4) as usize].next;
        Some(node)
    }

    /// `cuddDeallocNode`: adds the node to the head of the free list.
    pub(crate) fn dealloc_node(&mut self, node: u32) {
        self.nodes[(node >> 4) as usize].next = self.next_free;
        self.next_free = node;
    }

    /// `cuddUniqueInter`: checks the unique table for the existence of an internal node and
    /// creates it if it does not exist. A new node comes back with reference count 0 and
    /// increments the reference counts of `t` and `e`. `None` is `NULL`.
    pub(crate) fn unique_inter(&mut self, index: u32, t: Bdd, e: Bdd) -> Option<Bdd> {
        if index as usize >= self.size {
            let amount = DD_DEFAULT_RESIZE.max(self.size / 20);
            if !self.resize_table(index as i32, amount) {
                return None;
            }
        }
        let level = self.perm[index as usize] as usize;
        let (mut previous, looking) = self.chain_walk(level, t, e);
        if self.nodes[(looking >> 4) as usize].t == t.0
            && self.nodes[(looking >> 4) as usize].e == e.0
        {
            if self.nodes[(looking >> 4) as usize].rf == 0 {
                self.reclaim(Bdd(looking));
            }
            return Some(Bdd(looking));
        }
        // (Automatic reordering is not ported.)
        let (keys, max_keys, sub_dead) = {
            let st = &self.subtables[level];
            (st.keys, st.max_keys, st.dead)
        };
        if keys > max_keys {
            if self.gc_enabled
                && (self.dead > self.min_dead
                    || (self.dead > self.min_dead / 2
                        && f64::from(sub_dead) > f64::from(keys) * 0.95))
            {
                // too many dead
                let _ = self.cudd_garbage_collect(true);
            } else {
                self.rehash(level as i32);
            }
            // Update pointer to insertion point. In the case of rehashing, the slot may have
            // changed. In the case of garbage collection, the predecessor may have been dead.
            (previous, _) = self.chain_walk(level, t, e);
        }
        let gc_number = self.garbage_collections;
        let looking_node = self.alloc_node()?;
        self.keys = self.keys.wrapping_add(1);
        self.subtables[level].keys += 1;
        if gc_number != self.garbage_collections {
            (previous, _) = self.chain_walk(level, t, e);
        }
        let succ = match previous {
            Prev::Slot(pos) => self.subtables[level].nodelist[pos],
            Prev::Node(n) => self.nodes[(n >> 4) as usize].next,
        };
        let nd = &mut self.nodes[(looking_node >> 4) as usize];
        nd.index = index;
        nd.t = t.0;
        nd.e = e.0;
        nd.next = succ;
        match previous {
            Prev::Slot(pos) => self.subtables[level].nodelist[pos] = looking_node,
            Prev::Node(n) => self.nodes[(n >> 4) as usize].next = looking_node,
        }
        self.cudd_ref(t); // we know t is a regular pointer
        self.cudd_ref(e);
        Some(Bdd(looking_node))
    }

    /// The hash and the chain walk of `cuddUniqueInter` for the subtable at `level`.
    fn chain_walk(&self, level: usize, t: Bdd, e: Bdd) -> (Prev, u32) {
        let st = &self.subtables[level];
        let pos = dd_hash(t.0, e.0, st.shift);
        find_in_chain(&self.nodes, &st.nodelist, pos, t.0, e.0)
    }

    /// `cuddUniqueConst`: checks the unique table for the existence of a constant node and
    /// creates it if it does not exist.
    pub(crate) fn unique_const(&mut self, value: f64) -> Option<Bdd> {
        if self.constants.keys > self.constants.max_keys {
            if self.gc_enabled
                && (self.dead > self.min_dead
                    || 10 * u64::from(self.constants.dead) > 9 * u64::from(self.constants.keys))
            {
                // too many dead
                let _ = self.cudd_garbage_collect(true);
            } else {
                self.rehash(crate::manager::CONST_INDEX as i32);
            }
        }
        let mut value = value;
        // cuddAdjust is a no-op with IEEE 754.
        if value.abs() < self.epsilon {
            value = 0.0;
        }
        let bits = value.to_bits();
        let pos = dd_hash(bits as u32, (bits >> 32) as u32, self.constants.shift);
        let mut looking = self.constants.nodelist[pos];
        // Here we compare values both for equality and for difference less than epsilon. The
        // first comparison is required when values are infinite, since Infinity - Infinity is
        // NaN and NaN < X is 0 for every X.
        while looking != 0 {
            let v = self.const_value(Bdd(looking));
            #[allow(clippy::float_cmp)]
            let same = v == value || (v - value).abs() < self.epsilon;
            if same {
                if self.nodes[(looking >> 4) as usize].rf == 0 {
                    self.reclaim(Bdd(looking));
                }
                return Some(Bdd(looking));
            }
            looking = self.nodes[(looking >> 4) as usize].next;
        }
        self.keys = self.keys.wrapping_add(1);
        self.constants.keys += 1;
        let n = self.alloc_node()?;
        let succ = self.constants.nodelist[pos];
        let nd = &mut self.nodes[(n >> 4) as usize];
        nd.index = crate::manager::CONST_INDEX;
        nd.t = bits as u32;
        nd.e = (bits >> 32) as u32;
        nd.next = succ;
        self.constants.nodelist[pos] = n;
        Some(Bdd(n))
    }

    /// `cuddV`: the value of a constant node.
    pub(crate) fn const_value(&self, f: Bdd) -> f64 {
        let nd = &self.nodes[f.id()];
        f64::from_bits(u64::from(nd.t) | (u64::from(nd.e) << 32))
    }

    /// `cuddRehash`: doubles the size of a unique subtable and rehashes its contents.
    /// `i == CONST_INDEX` is the constant subtable.
    pub(crate) fn rehash(&mut self, i: i32) {
        if self.gc_frac == DD_GC_FRAC_HI && self.slots > self.loose_up_to {
            self.gc_frac = DD_GC_FRAC_LO;
            self.min_dead = (DD_GC_FRAC_LO * f64::from(self.slots)) as u32;
        }
        if self.gc_frac != DD_GC_FRAC_MIN && self.memused > self.maxmem {
            self.gc_frac = DD_GC_FRAC_MIN;
            self.min_dead = (DD_GC_FRAC_MIN * f64::from(self.slots)) as u32;
            // (cuddShrinkDeathRow: the death row is always empty.)
            if self.cudd_garbage_collect(true) > 0 {
                return;
            }
        }
        let (slots, oldslots);
        if i != crate::manager::CONST_INDEX as i32 {
            let i = i as usize;
            oldslots = self.subtables[i].slots;
            let oldshift = self.subtables[i].shift;
            let oldnodelist = std::mem::take(&mut self.subtables[i].nodelist);
            // Compute the new size of the subtable.
            slots = oldslots << 1;
            let shift = oldshift - 1;
            let mut nodelist = vec![0u32; slots as usize];
            {
                let st = &mut self.subtables[i];
                st.slots = slots;
                st.shift = shift;
                st.max_keys = slots * crate::manager::DD_MAX_SUBTABLE_DENSITY;
            }
            // Move the nodes from the old table to the new table. This code depends on the
            // type of hash function. It assumes that the effect of doubling the size of the
            // table is to retain one more bit of the 32-bit hash value. The additional bit is
            // the LSB.
            for j in 0..oldslots as usize {
                let mut node = oldnodelist[j];
                let mut even_p = Prev::Slot(j << 1);
                let mut odd_p = Prev::Slot((j << 1) + 1);
                while node != 0 {
                    let next = self.nodes[(node >> 4) as usize].next;
                    let (t, e) = (
                        self.nodes[(node >> 4) as usize].t,
                        self.nodes[(node >> 4) as usize].e,
                    );
                    let pos = dd_hash(t, e, shift);
                    if pos & 1 != 0 {
                        set_prev(&mut self.nodes, &mut nodelist, odd_p, node);
                        odd_p = Prev::Node(node);
                    } else {
                        set_prev(&mut self.nodes, &mut nodelist, even_p, node);
                        even_p = Prev::Node(node);
                    }
                    node = next;
                }
                // *evenP = *oddP = sentinel
                set_prev(&mut self.nodes, &mut nodelist, even_p, 0);
                set_prev(&mut self.nodes, &mut nodelist, odd_p, 0);
            }
            self.subtables[i].nodelist = nodelist;
        } else {
            oldslots = self.constants.slots;
            let oldshift = self.constants.shift;
            let oldnodelist = std::mem::take(&mut self.constants.nodelist);
            // The constant subtable is never subjected to reordering. Therefore, when it is
            // resized, it is because it has just reached the maximum load. We can safely just
            // double the size, with no need for the loop we use for the other tables.
            slots = oldslots << 1;
            let shift = oldshift - 1;
            self.constants.slots = slots;
            self.constants.shift = shift;
            self.constants.max_keys = slots * crate::manager::DD_MAX_SUBTABLE_DENSITY;
            let mut nodelist = vec![0u32; slots as usize];
            for j in 0..oldslots as usize {
                let mut node = oldnodelist[j];
                while node != 0 {
                    let next = self.nodes[(node >> 4) as usize].next;
                    let bits = self.const_value(Bdd(node)).to_bits();
                    let pos = dd_hash(bits as u32, (bits >> 32) as u32, shift);
                    self.nodes[(node >> 4) as usize].next = nodelist[pos];
                    nodelist[pos] = node;
                    node = next;
                }
            }
            self.constants.nodelist = nodelist;
        }
        // Update global data.
        self.memused += (slots - oldslots) as usize * 8;
        self.slots += slots - oldslots;
        self.fix_limits();
    }

    /// `cuddSlowTableGrowth`: adjusts parameters of a table to slow down its growth.
    #[allow(dead_code)]
    pub(crate) fn slow_table_growth(&mut self) {
        self.max_cache_hard = self.cache_slots - 1;
        self.cache_slack = -(self.cache_slots as i32 + 1);
        for st in &mut self.subtables[..self.size] {
            st.max_keys <<= 2;
        }
        self.gc_frac = DD_GC_FRAC_MIN;
        self.min_dead = (DD_GC_FRAC_MIN * f64::from(self.slots)) as u32;
    }

    /// `ddFixLimits`: adjusts the values of table limits. If the computed table is too small
    /// according to the new values, it is resized.
    pub(crate) fn fix_limits(&mut self) {
        self.min_dead = (self.gc_frac * f64::from(self.slots)) as u32;
        self.cache_slack =
            self.max_cache_hard
                .min(DD_MAX_CACHE_TO_SLOTS_RATIO.wrapping_mul(self.slots)) as i32
                - 2 * self.cache_slots as i32;
        if self.cache_slots < self.slots / 2 && self.cache_slack >= 0 {
            self.cache_resize();
        }
    }

    /// `ddResizeTable`: increases the number of subtables so that it meets or exceeds `index`
    /// (`index >= 0` here). `amount` is the spare space allocated to prevent frequent
    /// resizing. The new projection functions are created. Returns false on failure.
    pub(crate) fn resize_table(&mut self, index: i32, amount: usize) -> bool {
        let oldsize = self.size;
        let num_slots = self.init_slots;
        let index = index as usize;
        // The "easy case" of C (room in the arrays) and the reallocation differ only in the
        // memory they use; the arrays here are `Vec`s.
        if index >= self.max_size {
            self.max_size = index + amount;
        }
        for i in oldsize..=index {
            let shift = 32 - floor_log2(num_slots);
            self.subtables
                .push(Manager::new_subtable(num_slots, shift, i as u32, true));
            self.perm.push(i as i32);
            self.invperm.push(i as i32);
        }
        // Now that the table is in a coherent state, create the new projection functions.
        let (one, zero) = (self.one, self.one.inv());
        self.size = index + 1;
        self.slots += ((index + 1 - oldsize) as u32) * num_slots;
        self.fix_limits();
        for i in oldsize..=index {
            let Some(v) = self.unique_inter(i as u32, one, zero) else {
                for j in oldsize..i {
                    let v = self.vars[j];
                    self.iter_deref_bdd(v);
                    self.dealloc_node(v.0);
                    // Departure: CUDD leaves the freed projection nodes in `keys` and `dead`.
                    self.keys = self.keys.wrapping_sub(1);
                    self.dead = self.dead.wrapping_sub(1);
                }
                self.vars.truncate(oldsize);
                self.subtables.truncate(oldsize);
                self.perm.truncate(oldsize);
                self.invperm.truncate(oldsize);
                self.size = oldsize;
                self.slots -= ((index + 1 - oldsize) as u32) * num_slots;
                self.fix_limits();
                return false;
            };
            self.vars.push(v);
            self.cudd_ref(v);
        }
        true
    }

    /// `cuddGarbageCollect`: returns the dead nodes to the free list. If `clear_cache` is
    /// false, the cache is not cleared; this is only right when the cache has been cleared
    /// right before (as in reordering). Returns the number of deleted nodes.
    pub(crate) fn cudd_garbage_collect(&mut self, clear_cache: bool) -> i32 {
        // (The death row is always empty; there are no hooks.)
        if self.dead == 0 {
            return 0;
        }
        // If many nodes are being reclaimed, we want to resize the tables more aggressively,
        // to reduce the frequency of garbage collection.
        if clear_cache
            && self.gc_frac == DD_GC_FRAC_LO
            && self.slots <= self.loose_up_to
            && self.stash
        {
            self.min_dead = (DD_GC_FRAC_HI * f64::from(self.slots)) as u32;
            self.gc_frac = DD_GC_FRAC_HI;
            return 0;
        }
        self.garbage_collections += 1;
        // Remove references to garbage collected nodes from the cache.
        if clear_cache {
            for i in 0..self.cache_slots as usize {
                let c = self.cache[i];
                if c.data != 0 {
                    let h_dead = (c.f & 0x2) != 0 && self.nodes[((c.h & !1) >> 4) as usize].rf == 0;
                    let data_dead =
                        c.data != 1 && self.nodes[((c.data & !1) >> 4) as usize].rf == 0;
                    if self.nodes[(c.f >> 4) as usize].rf == 0
                        || self.nodes[(c.g >> 4) as usize].rf == 0
                        || h_dead
                        || data_dead
                    {
                        self.cache[i].data = 0;
                        self.cache_deletions += 1.0;
                    }
                }
            }
        }
        // Now return dead nodes to free list. Count them for sanity check.
        let mut total_deleted: u32 = 0;
        for i in 0..self.size {
            if self.subtables[i].dead == 0 {
                continue;
            }
            let mut nodelist = std::mem::take(&mut self.subtables[i].nodelist);
            let mut deleted: u32 = 0;
            for j in 0..self.subtables[i].slots as usize {
                let mut last_p = Prev::Slot(j);
                let mut node = nodelist[j];
                while node != 0 {
                    let next = self.nodes[(node >> 4) as usize].next;
                    if self.nodes[(node >> 4) as usize].rf == 0 {
                        deleted += 1;
                    } else {
                        set_prev(&mut self.nodes, &mut nodelist, last_p, node);
                        last_p = Prev::Node(node);
                    }
                    node = next;
                }
                set_prev(&mut self.nodes, &mut nodelist, last_p, 0);
            }
            self.subtables[i].nodelist = nodelist;
            // (ddReportRefMess is a diagnostic print and is not ported.)
            total_deleted += deleted;
            self.subtables[i].keys -= deleted;
            self.subtables[i].dead = 0;
        }
        if self.constants.dead != 0 {
            let mut nodelist = std::mem::take(&mut self.constants.nodelist);
            let mut deleted: u32 = 0;
            for j in 0..self.constants.slots as usize {
                let mut last_p = Prev::Slot(j);
                let mut node = nodelist[j];
                while node != 0 {
                    let next = self.nodes[(node >> 4) as usize].next;
                    if self.nodes[(node >> 4) as usize].rf == 0 {
                        deleted += 1;
                    } else {
                        set_prev(&mut self.nodes, &mut nodelist, last_p, node);
                        last_p = Prev::Node(node);
                    }
                    node = next;
                }
                set_prev(&mut self.nodes, &mut nodelist, last_p, 0);
            }
            self.constants.nodelist = nodelist;
            total_deleted += deleted;
            self.constants.keys -= deleted;
            self.constants.dead = 0;
        }
        self.keys = self.keys.wrapping_sub(total_deleted);
        self.dead = 0;
        self.rebuild_free_list();
        total_deleted as i32
    }

    /// The end of `cuddGarbageCollect` without `DD_UNSORTED_FREE_LIST`: the free list is
    /// rebuilt in the order of the memory blocks, newest block first, by increasing address
    /// inside a block, from every node with reference count 0.
    fn rebuild_free_list(&mut self) {
        let mut sentry: Option<u32> = None;
        self.next_free = 0;
        for chunk in (0..self.chunks).rev() {
            let start = 1 + chunk * DD_MEM_CHUNK;
            for k in 0..DD_MEM_CHUNK {
                let id = start + k;
                if self.nodes[id].rf == 0 {
                    let h = Bdd::of_id(id).0;
                    match sentry {
                        None => self.next_free = h,
                        Some(s) => self.nodes[(s >> 4) as usize].next = h,
                    }
                    sentry = Some(h);
                }
            }
        }
        if let Some(s) = sentry {
            self.nodes[(s >> 4) as usize].next = 0;
        }
    }
}
