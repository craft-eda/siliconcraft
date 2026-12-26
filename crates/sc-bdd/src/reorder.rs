//! Dynamic reordering: `cuddReorder.c` (`Cudd_ReduceHeap` with sifting, `Cudd_ShuffleHeap`,
//! `cuddSifting`, `cuddSwapInPlace`) and the part of `cuddTreeSifting` (`cuddGroup.c`) that
//! runs without a variable group tree.
//!
//! Port of CUDD 3.0.0. Copyright (c) 1995-2004, Regents of the University of Colorado. BSD-3-Clause,
//! see `LICENSE-CUDD`.
//!
//! Reordering happens only when the caller asks for it. The moves of sifting are kept in a
//! `Vec`, newest last, where C keeps a list with the newest first.

use crate::manager::DD_MAX_SUBTABLE_DENSITY;
use crate::qsort::util_qsort;
use crate::table::{dd_hash, find_in_chain, set_prev};
use crate::{Error, Manager};

/// `Move` of `cuddInt.h`: a swap of the variables at levels `x < y` and the size afterwards.
#[derive(Clone, Copy)]
struct Move {
    x: i32,
    y: i32,
    size: i32,
}

/// `IndexKey` of `cuddInt.h`.
#[derive(Clone, Copy)]
struct IndexKey {
    index: i32,
    keys: i32,
}

/// The state of `cuddSwapInPlace` between its parts: the lists of the two subtables, taken out
/// of the manager.
struct Swap {
    xindex: u32,
    yindex: u32,
    xlist: Vec<u32>,
    ylist: Vec<u32>,
    xslots: u32,
    xshift: u32,
    yslots: u32,
    yshift: u32,
    newxkeys: i32,
    newykeys: i32,
}

impl Manager {
    /// `Cudd_ReduceHeap` with `CUDD_REORDER_SIFT`: reorders the variables by sifting. Does
    /// nothing when fewer than `min_size` nodes are alive.
    ///
    /// Without a variable group tree, `cuddTreeSifting` makes a temporary tree with one group
    /// of all variables; a group of one variable is not reordered.
    ///
    /// # Errors
    ///
    /// `Error::MemoryOut` when a node cannot be allocated. As in CUDD, such an error inside a
    /// level swap leaves the manager inconsistent: it is fatal and the manager must be dropped.
    pub fn reduce_heap_sift(&mut self, min_size: u32) -> Result<(), Error> {
        // Don't reorder if there are too many dead nodes.
        if self.keys.wrapping_sub(self.dead) < min_size {
            return Ok(());
        }
        // This call to Cudd_ReduceHeap does initiate reordering. Therefore we count it.
        self.reorderings += 1;
        self.reorder_preprocess();
        self.dd_total_number_swapping = 0;
        if self.keys > self.peak_live_nodes {
            self.peak_live_nodes = self.keys;
        }
        // cuddTreeSifting: initialize the group of each subtable to itself, then reorder the
        // temporary tree (one leaf of `size` variables).
        for i in 0..self.size {
            self.subtables[i].next = i as u32;
        }
        let ok = if self.size > 1 {
            // ddReorderChildren: lower = perm[invperm[0]] = 0 and upper = size - 1.
            self.cudd_sifting(0, self.size as i32 - 1)
        } else {
            true
        };
        if !ok {
            return Err(Error::MemoryOut);
        }
        self.reorder_postprocess();
        let constants = self.constants.keys;
        let next_dyn = (self.keys.wrapping_sub(constants).wrapping_add(1))
            .wrapping_mul(2)
            .wrapping_add(constants); // DD_DYN_RATIO = 2
        if self.reorderings < 20 || next_dyn > self.next_dyn {
            self.next_dyn = next_dyn;
        } else {
            self.next_dyn += 20;
        }
        self.reordered = true;
        Ok(())
    }

    /// `Cudd_ShuffleHeap`: reorders the variables so that the variable with index
    /// `perm[i]` is at level `i`.
    ///
    /// # Errors
    ///
    /// `Error::MemoryOut` when a node cannot be allocated. As in CUDD, such an error inside a
    /// level swap leaves the manager inconsistent: it is fatal and the manager must be dropped.
    ///
    /// # Panics
    ///
    /// Panics when `perm` is not a permutation of the indices of the variables.
    pub fn shuffle_heap(&mut self, perm: &[u32]) -> Result<(), Error> {
        assert!(
            perm.len() >= self.size,
            "shuffle_heap: permutation too short"
        );
        let mut check = vec![false; self.size];
        for &p in &perm[..self.size] {
            assert!(
                (p as usize) < self.size && !check[p as usize],
                "shuffle_heap: not a permutation"
            );
            check[p as usize] = true;
        }
        // Don't waste time in case of identity permutation.
        let identity = (0..self.size).all(|i| perm[i] as i32 == self.invperm[i]);
        if identity {
            return Ok(());
        }
        self.reorder_preprocess();
        if self.keys > self.peak_live_nodes {
            self.peak_live_nodes = self.keys;
        }
        // (No variable group tree: the checks of the tree pass.)
        let ok = self.dd_shuffle(perm);
        self.reorder_postprocess();
        if ok { Ok(()) } else { Err(Error::MemoryOut) }
    }

    /// `ddReorderPreprocess`: clears the cache, collects the garbage so that there are no
    /// dead nodes, counts the isolated projection functions and builds the interaction matrix.
    fn reorder_preprocess(&mut self) {
        // Clear the cache.
        self.cache_flush();
        // Eliminate dead nodes. Do not scan the cache again.
        let _ = self.cudd_garbage_collect(false);
        // Initialize number of isolated projection functions.
        self.isolated = 0;
        for i in 0..self.size {
            if self.nodes[self.vars[i].id()].rf == 1 {
                self.isolated += 1;
            }
        }
        // Initialize the interaction matrix.
        self.init_interact();
    }

    /// `ddReorderPostprocess`: frees the interaction matrix.
    fn reorder_postprocess(&mut self) {
        self.interact = Vec::new();
    }

    /// `(table->keys - table->isolated)` as an `int`.
    fn size_now(&self) -> i32 {
        self.keys.wrapping_sub(self.isolated) as i32
    }

    /// `cuddSifting`: Rudell's sifting algorithm. Orders the variables by the number of
    /// entries in their subtables and sifts each to its best position between `lower` and
    /// `upper`. Assumes that no dead nodes are present.
    pub(crate) fn cudd_sifting(&mut self, lower: i32, upper: i32) -> bool {
        let size = self.size;
        // Find order in which to sift variables.
        let mut var: Vec<IndexKey> = (0..size)
            .map(|i| {
                let x = self.perm[i] as usize;
                IndexKey {
                    index: i as i32,
                    keys: self.subtables[x].keys as i32,
                }
            })
            .collect();
        // ddUniqueCompare: more keys first.
        util_qsort(&mut var, |a, b| i64::from(b.keys) - i64::from(a.keys));
        // Now sift.
        let limit = (self.sift_max_var.max(0) as usize).min(size);
        for k in var.iter().take(limit) {
            if self.dd_total_number_swapping >= self.sift_max_swap {
                break;
            }
            let x = self.perm[k.index as usize];
            if x < lower || x > upper || self.subtables[x as usize].bind_var == 1 {
                continue;
            }
            if !self.sifting_aux(x, lower, upper) {
                return false;
            }
        }
        true
    }

    /// `ddSiftingAux`: given `xLow <= x <= xHigh`, moves `x` up and down between the
    /// boundaries, finds the best position and does the required changes.
    fn sifting_aux(&mut self, x: i32, x_low: i32, x_high: i32) -> bool {
        let mut x = x;
        let initial_size = self.size_now();
        if x == x_low {
            let Some(md) = self.sifting_down(x, x_high) else {
                return false;
            };
            // At this point x --> xHigh unless bounding occurred. Move backward and stop at
            // best position.
            if !self.sifting_backward(initial_size, &md) {
                return false;
            }
        } else if x == x_high {
            let Some(mu) = self.sifting_up(x, x_low) else {
                return false;
            };
            if !self.sifting_backward(initial_size, &mu) {
                return false;
            }
        } else if (x - x_low) > (x_high - x) {
            // must go down first: shorter
            let Some(md) = self.sifting_down(x, x_high) else {
                return false;
            };
            // At this point x --> xHigh unless bounding occurred.
            if let Some(last) = md.last() {
                x = last.y;
            }
            let Some(mu) = self.sifting_up(x, x_low) else {
                return false;
            };
            // Move backward and stop at best position.
            if !self.sifting_backward(initial_size, &mu) {
                return false;
            }
        } else {
            // must go up first: shorter
            let Some(mu) = self.sifting_up(x, x_low) else {
                return false;
            };
            // At this point x --> xLow unless bounding occurred.
            if let Some(last) = mu.last() {
                x = last.x;
            }
            let Some(md) = self.sifting_down(x, x_high) else {
                return false;
            };
            // Move backward and stop at best position.
            if !self.sifting_backward(initial_size, &md) {
                return false;
            }
        }
        true
    }

    /// `ddSiftingUp`: moves `y` up until it reaches the bound `xLow` or the size of the heap
    /// increases too much. Returns the moves, oldest first (`None` is out of memory).
    fn sifting_up(&mut self, y: i32, x_low: i32) -> Option<Vec<Move>> {
        let mut y = y;
        let mut moves = Vec::new();
        let yindex = self.invperm[y as usize];
        // Initialize the lower bound. The part of the DD below y will not change. The part of
        // the DD above y that does not interact with y will not change. The rest may vanish
        // in the best case, except for the nodes at level xLow, which will not vanish,
        // regardless.
        let mut limit_size = self.size_now();
        let mut l = limit_size;
        for x in x_low + 1..y {
            let xindex = self.invperm[x as usize];
            if self.test_interact(xindex, yindex) {
                let isolated = i32::from(self.nodes[self.vars[xindex as usize].id()].rf == 1);
                l -= self.subtables[x as usize].keys as i32 - isolated;
            }
        }
        let isolated = i32::from(self.nodes[self.vars[yindex as usize].id()].rf == 1);
        l -= self.subtables[y as usize].keys as i32 - isolated;
        let mut x = y - 1; // cuddNextLow
        while x >= x_low && l <= limit_size {
            let xindex = self.invperm[x as usize];
            let size = self.swap_in_place(x, y);
            if size == 0 {
                return None;
            }
            // Update the lower bound.
            if self.test_interact(xindex, yindex) {
                let isolated = i32::from(self.nodes[self.vars[xindex as usize].id()].rf == 1);
                l += self.subtables[y as usize].keys as i32 - isolated;
            }
            moves.push(Move { x, y, size });
            if f64::from(size) > f64::from(limit_size) * self.max_growth {
                break;
            }
            if size < limit_size {
                limit_size = size;
            }
            y = x;
            x = y - 1;
        }
        Some(moves)
    }

    /// `ddSiftingDown`: moves `x` down until it reaches the bound `xHigh` or the size of the
    /// heap increases too much. Returns the moves, oldest first (`None` is out of memory).
    fn sifting_down(&mut self, x: i32, x_high: i32) -> Option<Vec<Move>> {
        let mut x = x;
        let mut moves = Vec::new();
        // Initialize R.
        let xindex = self.invperm[x as usize];
        let mut limit_size = self.size_now();
        let mut size = limit_size;
        let mut r = 0;
        for y in (x + 1..=x_high).rev() {
            let yindex = self.invperm[y as usize];
            if self.test_interact(xindex, yindex) {
                let isolated = i32::from(self.nodes[self.vars[yindex as usize].id()].rf == 1);
                r += self.subtables[y as usize].keys as i32 - isolated;
            }
        }
        let mut y = x + 1; // cuddNextHigh
        while y <= x_high && size - r < limit_size {
            // Update upper bound on node decrease.
            let yindex = self.invperm[y as usize];
            if self.test_interact(xindex, yindex) {
                let isolated = i32::from(self.nodes[self.vars[yindex as usize].id()].rf == 1);
                r -= self.subtables[y as usize].keys as i32 - isolated;
            }
            size = self.swap_in_place(x, y);
            if size == 0 {
                return None;
            }
            moves.push(Move { x, y, size });
            if f64::from(size) > f64::from(limit_size) * self.max_growth {
                break;
            }
            if size < limit_size {
                limit_size = size;
            }
            x = y;
            y = x + 1;
        }
        Some(moves)
    }

    /// `ddSiftingBackward`: given a set of moves, returns the heap to the position giving the
    /// minimum size. In case of ties, returns to the closest position giving the minimum size.
    fn sifting_backward(&mut self, size: i32, moves: &[Move]) -> bool {
        let mut size = size;
        for m in moves {
            if m.size < size {
                size = m.size;
            }
        }
        // The newest move comes first in C.
        for m in moves.iter().rev() {
            if m.size == size {
                return true;
            }
            if self.swap_in_place(m.x, m.y) == 0 {
                return false;
            }
        }
        true
    }

    /// `ddShuffle`: reorders the variables according to a given permutation by a series of
    /// upward sifts. Assumes that no dead nodes are present and that the interaction matrix
    /// is initialized.
    fn dd_shuffle(&mut self, permutation: &[u32]) -> bool {
        self.dd_total_number_swapping = 0;
        for level in 0..self.size {
            let index = permutation[level];
            let position = self.perm[index as usize];
            if !self.sift_up(position, level as i32) {
                return false;
            }
        }
        true
    }

    /// `ddSiftUp`: takes a variable from position `x` and sifts it up to position `xLow`.
    fn sift_up(&mut self, x: i32, x_low: i32) -> bool {
        let mut x = x;
        let mut y = x - 1;
        while y >= x_low {
            if self.swap_in_place(y, x) == 0 {
                return false;
            }
            x = y;
            y = x - 1;
        }
        true
    }

    /// `cuddSwapInPlace`: swaps the adjacent variables at levels `x < y`. Assumes that no
    /// dead nodes are present on entry and guarantees that there are none on exit. Returns
    /// the number of keys without the isolated projection functions, 0 on failure.
    pub(crate) fn swap_in_place(&mut self, x: i32, y: i32) -> i32 {
        let (xl, yl) = (x as usize, y as usize);
        self.dd_total_number_swapping += 1;
        // Get parameters of x subtable and of y subtable.
        let xindex = self.invperm[xl] as u32;
        let yindex = self.invperm[yl] as u32;
        let oldxkeys = self.subtables[xl].keys as i32;
        let oldykeys = self.subtables[yl].keys as i32;
        let mut sw = Swap {
            xindex,
            yindex,
            xlist: std::mem::take(&mut self.subtables[xl].nodelist),
            ylist: std::mem::take(&mut self.subtables[yl].nodelist),
            xslots: self.subtables[xl].slots,
            xshift: self.subtables[xl].shift,
            yslots: self.subtables[yl].slots,
            yshift: self.subtables[yl].shift,
            newxkeys: oldxkeys,
            newykeys: oldykeys,
        };
        if self.test_interact(xindex as i32, yindex as i32) {
            sw.newxkeys = 0;
            // Check whether the two projection functions involved in this swap are isolated.
            // At the end, we'll be able to tell how many isolated projection functions are
            // there by checking only these two functions again. This is done to eliminate the
            // isolated projection functions from the node count.
            let mut isolated = -(i32::from(self.nodes[self.vars[xindex as usize].id()].rf == 1)
                + i32::from(self.nodes[self.vars[yindex as usize].id()].rf == 1));
            // The nodes in the x layer that do not depend on y will stay there; the others
            // are put in a chain. The chain is handled as a LIFO; g points to the beginning.
            let g = self.swap_split_x(&mut sw, oldxkeys);
            if !self.swap_reexpress(&mut sw, g) {
                // cuddSwapOutOfMem
                self.subtables[xl].nodelist = sw.xlist;
                self.subtables[yl].nodelist = sw.ylist;
                return 0;
            }
            self.swap_gc_y(&mut sw);
            isolated += i32::from(self.nodes[self.vars[xindex as usize].id()].rf == 1)
                + i32::from(self.nodes[self.vars[yindex as usize].id()].rf == 1);
            self.isolated = self.isolated.wrapping_add(isolated as u32);
        }
        // Set the appropriate fields in table.
        self.subtables[xl].nodelist = sw.ylist;
        self.subtables[xl].slots = sw.yslots;
        self.subtables[xl].shift = sw.yshift;
        self.subtables[xl].keys = sw.newykeys as u32;
        self.subtables[xl].max_keys = sw.yslots * DD_MAX_SUBTABLE_DENSITY;
        let bind = self.subtables[xl].bind_var;
        self.subtables[xl].bind_var = self.subtables[yl].bind_var;
        self.subtables[yl].bind_var = bind;

        self.subtables[yl].nodelist = sw.xlist;
        self.subtables[yl].slots = sw.xslots;
        self.subtables[yl].shift = sw.xshift;
        self.subtables[yl].keys = sw.newxkeys as u32;
        self.subtables[yl].max_keys = sw.xslots * DD_MAX_SUBTABLE_DENSITY;

        self.perm[xindex as usize] = y;
        self.perm[yindex as usize] = x;
        self.invperm[xl] = yindex as i32;
        self.invperm[yl] = xindex as i32;

        self.keys = self
            .keys
            .wrapping_add((sw.newxkeys + sw.newykeys - oldxkeys - oldykeys) as u32);
        self.size_now()
    }

    /// Does `f` (a node of the x layer) depend on the variable `yindex`?
    fn depends_on_y(&self, f: u32, yindex: u32) -> bool {
        let n = &self.nodes[(f >> 4) as usize];
        self.nodes[(n.t >> 4) as usize].index == yindex
            || self.nodes[((n.e & !1) >> 4) as usize].index == yindex
    }

    /// The first part of `cuddSwapInPlace`: the nodes of the x layer that do not depend on y
    /// stay (in `xlist`, which is resized when its density is out of range); the others get
    /// the index of y and are chained as a LIFO. Returns the head of the chain.
    fn swap_split_x(&mut self, sw: &mut Swap, oldxkeys: i32) -> u32 {
        let mut g: u32 = 0;
        let (xslots, init_slots) = (sw.xslots, self.init_slots);
        if (oldxkeys >= xslots as i32 || xslots == init_slots)
            && oldxkeys <= (DD_MAX_SUBTABLE_DENSITY * xslots) as i32
        {
            for i in 0..xslots as usize {
                let mut previous_p = crate::table::Prev::Slot(i);
                let mut f = sw.xlist[i];
                while f != 0 {
                    let next = self.nodes[(f >> 4) as usize].next;
                    if !self.depends_on_y(f, sw.yindex) {
                        // stays
                        sw.newxkeys += 1;
                        set_prev(&mut self.nodes, &mut sw.xlist, previous_p, f);
                        previous_p = crate::table::Prev::Node(f);
                    } else {
                        self.nodes[(f >> 4) as usize].index = sw.yindex;
                        self.nodes[(f >> 4) as usize].next = g;
                        g = f;
                    }
                    f = next;
                }
                set_prev(&mut self.nodes, &mut sw.xlist, previous_p, 0);
            }
        } else {
            // resize xlist. Empty current xlist. Nodes that stay go to list h; nodes that
            // move go to list g.
            let mut h: u32 = 0;
            for i in 0..xslots as usize {
                let mut f = sw.xlist[i];
                while f != 0 {
                    let next = self.nodes[(f >> 4) as usize].next;
                    if !self.depends_on_y(f, sw.yindex) {
                        // stays
                        self.nodes[(f >> 4) as usize].next = h;
                        h = f;
                        sw.newxkeys += 1;
                    } else {
                        self.nodes[(f >> 4) as usize].index = sw.yindex;
                        self.nodes[(f >> 4) as usize].next = g;
                        g = f;
                    }
                    f = next;
                }
            }
            // Decide size of new subtable.
            let mut newxshift = sw.xshift;
            let mut newxslots = xslots;
            while oldxkeys as u32 > DD_MAX_SUBTABLE_DENSITY * newxslots {
                newxshift -= 1;
                newxslots <<= 1;
            }
            while (oldxkeys as u32) < newxslots && newxslots > init_slots {
                newxshift += 1;
                newxslots >>= 1;
            }
            self.slots = (i64::from(self.slots) + i64::from(newxslots) - i64::from(xslots)) as u32;
            self.min_dead = (self.gc_frac * f64::from(self.slots)) as u32;
            self.cache_slack = self
                .max_cache_hard
                .min(crate::manager::DD_MAX_CACHE_TO_SLOTS_RATIO.wrapping_mul(self.slots))
                as i32
                - 2 * self.cache_slots as i32;
            self.memused =
                (self.memused as i64 + (i64::from(newxslots) - i64::from(xslots)) * 8) as usize;
            sw.xslots = newxslots;
            sw.xshift = newxshift;
            // Initialize new subtable.
            sw.xlist = vec![0; newxslots as usize];
            // Move nodes that were parked in list h to their new home.
            let mut f = h;
            while f != 0 {
                let next = self.nodes[(f >> 4) as usize].next;
                let (f1, f0) = (
                    self.nodes[(f >> 4) as usize].t,
                    self.nodes[(f >> 4) as usize].e,
                );
                // Check xlist for pair (f11,f01).
                let posn = dd_hash(f1, f0, sw.xshift);
                let (previous_p, _) = find_in_chain(&self.nodes, &sw.xlist, posn, f1, f0);
                let succ = match previous_p {
                    crate::table::Prev::Slot(p) => sw.xlist[p],
                    crate::table::Prev::Node(n) => self.nodes[(n >> 4) as usize].next,
                };
                self.nodes[(f >> 4) as usize].next = succ;
                set_prev(&mut self.nodes, &mut sw.xlist, previous_p, f);
                f = next;
            }
        }
        g
    }

    /// The second part of `cuddSwapInPlace`: re-expresses the x nodes of the chain `g` (their
    /// index is already y) with new children, creating nodes in the x layer as needed, and
    /// inserts them into `ylist`. Returns false when out of memory.
    fn swap_reexpress(&mut self, sw: &mut Swap, g: u32) -> bool {
        let yindex = sw.yindex;
        let mut f = g;
        while f != 0 {
            let next = self.nodes[(f >> 4) as usize].next;
            // Find f1, f0, f11, f10, f01, f00.
            let f1 = self.nodes[(f >> 4) as usize].t;
            let (f11, f10) = if self.nodes[(f1 >> 4) as usize].index == yindex {
                (
                    self.nodes[(f1 >> 4) as usize].t,
                    self.nodes[(f1 >> 4) as usize].e,
                )
            } else {
                (f1, f1)
            };
            let f0raw = self.nodes[(f >> 4) as usize].e;
            let comple = f0raw & 1 != 0;
            let f0 = f0raw & !1;
            let (mut f01, mut f00) = if self.nodes[(f0 >> 4) as usize].index == yindex {
                (
                    self.nodes[(f0 >> 4) as usize].t,
                    self.nodes[(f0 >> 4) as usize].e,
                )
            } else {
                (f0, f0)
            };
            if comple {
                f01 ^= 1;
                f00 ^= 1;
            }
            // Decrease ref count of f1.
            self.dec_ref(f1);
            // Create the new T child.
            let newf1;
            if f11 == f01 {
                newf1 = f11;
                self.inc_ref(newf1);
            } else {
                let Some(n) = self.swap_find_or_make(sw, f11, f01) else {
                    return false;
                };
                newf1 = n;
            }
            self.nodes[(f >> 4) as usize].t = newf1;
            // Do the same for f0, keeping complement dots into account. Decrease ref count of f0.
            self.dec_ref(f0);
            // Create the new E child.
            let newf0;
            if f10 == f00 {
                newf0 = f00;
                self.inc_ref(newf0);
            } else {
                // make sure f10 is regular
                let newcomplement = f10 & 1 != 0;
                let (a, b) = if newcomplement {
                    (f10 ^ 1, f00 ^ 1)
                } else {
                    (f10, f00)
                };
                let Some(n) = self.swap_find_or_make(sw, a, b) else {
                    return false;
                };
                newf0 = if newcomplement { n ^ 1 } else { n };
            }
            self.nodes[(f >> 4) as usize].e = newf0;
            // Insert the modified f in ylist. The modified f does not already exists in ylist.
            // (Because of the uniqueness of the cofactors.)
            let posn = dd_hash(newf1, newf0, sw.yshift);
            sw.newykeys += 1;
            let (previous_p, _) = find_in_chain(&self.nodes, &sw.ylist, posn, newf1, newf0);
            let succ = match previous_p {
                crate::table::Prev::Slot(p) => sw.ylist[p],
                crate::table::Prev::Node(n) => self.nodes[(n >> 4) as usize].next,
            };
            self.nodes[(f >> 4) as usize].next = succ;
            set_prev(&mut self.nodes, &mut sw.ylist, previous_p, f);
            f = next;
        }
        true
    }

    /// Looks up the triple (xindex, t, e) in `xlist`; increments the reference count of the
    /// node found, or creates the node with reference count 1 (and references `t` and `e`).
    /// `t` is regular. `None` is out of memory.
    fn swap_find_or_make(&mut self, sw: &mut Swap, t: u32, e: u32) -> Option<u32> {
        // Check xlist for the triple.
        let posn = dd_hash(t, e, sw.xshift);
        let (previous_p, newf) = find_in_chain(&self.nodes, &sw.xlist, posn, t, e);
        let nd = self.nodes[(newf >> 4) as usize];
        if nd.t == t && nd.e == e {
            self.inc_ref(newf);
            return Some(newf);
        }
        // no match
        let newf = self.dynamic_alloc_node()?;
        {
            let n = &mut self.nodes[(newf >> 4) as usize];
            n.index = sw.xindex;
            n.rf = 1;
            n.t = t;
            n.e = e;
        }
        // Insert newf in the collision list xlist[posn]; increase the ref counts of t and e.
        sw.newxkeys += 1;
        let succ = match previous_p {
            crate::table::Prev::Slot(p) => sw.xlist[p],
            crate::table::Prev::Node(n) => self.nodes[(n >> 4) as usize].next,
        };
        self.nodes[(newf >> 4) as usize].next = succ;
        set_prev(&mut self.nodes, &mut sw.xlist, previous_p, newf);
        self.inc_ref(t);
        self.inc_ref(e);
        Some(newf)
    }

    /// The last part of `cuddSwapInPlace`: garbage collects the y layer. Dead nodes of the
    /// y layer lose their children's references and go to the free list.
    fn swap_gc_y(&mut self, sw: &mut Swap) {
        for i in 0..sw.yslots as usize {
            let mut previous_p = crate::table::Prev::Slot(i);
            let mut f = sw.ylist[i];
            while f != 0 {
                let next = self.nodes[(f >> 4) as usize].next;
                if self.nodes[(f >> 4) as usize].rf == 0 {
                    let (t, e) = (
                        self.nodes[(f >> 4) as usize].t,
                        self.nodes[(f >> 4) as usize].e,
                    );
                    self.dec_ref(t);
                    self.dec_ref(e);
                    self.dealloc_node(f);
                    sw.newykeys -= 1;
                } else {
                    set_prev(&mut self.nodes, &mut sw.ylist, previous_p, f);
                    previous_p = crate::table::Prev::Node(f);
                }
                f = next;
            }
            set_prev(&mut self.nodes, &mut sw.ylist, previous_p, 0);
        }
    }

    /// `cuddSatInc(Cudd_Regular(h)->ref)`.
    fn inc_ref(&mut self, h: u32) {
        let r = &mut self.nodes[((h & !1) >> 4) as usize].rf;
        *r = r.wrapping_add(1);
    }

    /// `cuddSatDec(Cudd_Regular(h)->ref)`.
    fn dec_ref(&mut self, h: u32) {
        let r = &mut self.nodes[((h & !1) >> 4) as usize].rf;
        *r = r.wrapping_sub(1);
    }
}
