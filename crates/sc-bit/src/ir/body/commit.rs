//! The commit of a session, in parallel: every list is validated and written in blocks.
//!
//! The validation runs per block of the sorted lists (rows to kill, edited rows, rows made,
//! slots), the first error in block order is the error of the serial commit, and nothing is
//! written before every list has passed. The writes go through [`set_par`]: the chunks of a
//! column that hold a changed value are made unique (serially, O(chunks / 1024) pointers) and
//! every chunk is copied if a clone shares it and written by its own task; the chunks with no
//! changed value stay shared. The rows made are appended by `Column::extend` (serial, one
//! append for each column, the size of the rows made) and the roles are resolved by the
//! journal walk of `role_moves` (the identities are sorted in blocks, the walk is serial and O(J) for J replacements: each step reads what the later ones wrote). The result is the
//! same at any thread count and the same as the serial commit.

use super::*;

/// The new operands of rows, by row.
type RowEdits = Vec<(u32, [u32; 2])>;

impl<B: BorrowMut<BitIr> + Sync, F: FanMode> BitBody<B, F> {
    /// Writes the session back: kills the rows that died, writes the operands and slot drivers
    /// that changed, appends the rows of the gates made that are alive, moves the roles along
    /// the replacements and returns the handle. Dead rows stay (the compaction is
    /// [`BitBody::commit_compact_with`]); the slots that the session made are dropped.
    ///
    /// The gates made in the session get their rows here, in the order they were made, the ones
    /// that are dead (made, then replaced and deleted, or dropped by a renumbering) left out, so
    /// the rows follow creation order and no dead row is made. A role that a replacement chain
    /// carries to such a gate is dropped. Everything is checked before the first write, so a
    /// failed commit has written nothing.
    ///
    /// Serial and sized by the edits and the gates made; [`BitBody::commit_with`] is the
    /// parallel form.
    ///
    /// # Errors
    /// `BIT0002` when the rows made do not fit. `BIT0101` when a buffer or a floating node is
    /// left (the session has to propagate them first), a node that is not a gate died, an
    /// edited row changed its kind or a row or slot reads a node that is dead.
    pub fn commit(self) -> Result<(B, Committed), Diagnostic> {
        self.commit_with(&Serial)
    }

    /// [`BitBody::commit`] with the validation and the writes in parallel (see the module doc).
    ///
    /// # Errors
    /// As [`BitBody::commit`].
    pub fn commit_with<P: Par>(self, par: &P) -> Result<(B, Committed), Diagnostic> {
        let (ir, done, _) = self.commit_inner(par, false)?;
        Ok((ir, done))
    }

    /// [`BitBody::commit_with`] and then one compaction of the module: the dead rows are
    /// dropped and the live rows are numbered in session order (see [`BitIr::compact_module`]
    /// and the module `compact`). Returns the map from old to new ids for every holder of an
    /// id outside the body. The session and the compaction are written to a clone of the value,
    /// which replaces it when both have passed, so an error of either leaves the value as it was.
    /// The flow does not call it.
    ///
    /// A caller runs these first, in this order, so that no role is left on a row that goes
    /// that the compaction cannot take out: `sc_synth::arith::prune_unread_outputs` and
    /// `prune_unread_operands` (they take out the roles of the rows that nothing reads), then
    /// `lost_regions` and the dissolving of the regions it names (a region that lost an input).
    /// A role that is left on a dead row is refused (`BIT0126`).
    ///
    /// # Errors
    /// As [`BitBody::commit`]; `BIT0101` when the compaction finds a live holder of a row that
    /// goes; `BIT0126` for a role that cannot go and `BIT0127` for a wire driven by a row that
    /// goes.
    pub fn commit_compact_with<P: Par>(
        self,
        par: &P,
    ) -> Result<(B, Committed, NodeMap), Diagnostic> {
        let (ir, done, map) = self.commit_inner(par, true)?;
        Ok((ir, done, map.unwrap_or_default()))
    }

    /// The session order of the rows at commit: for each local id ascending, the row it names
    /// (the row of a gate made is its row after the commit). Rows that die are filtered by the
    /// compaction.
    fn session_order<P: Par>(&self, par: &P, made_row: &[u32]) -> Vec<u32> {
        let n = self.ops.len();
        let parts: Vec<Vec<u32>> = par.map(n.div_ceil(BLOCK), |b| {
            let mut v = Vec::new();
            for l in (b * BLOCK).max(1)..((b + 1) * BLOCK).min(n) {
                let g = self.ident.get(l as u32);
                if g & MADE == 0 {
                    v.push(g);
                } else {
                    let r = made_row[(g & !MADE) as usize];
                    if r != u32::MAX {
                        v.push(r);
                    }
                }
            }
            v
        });
        join(par, &parts)
    }

    fn commit_inner<P: Par>(
        self,
        par: &P,
        compact: bool,
    ) -> Result<(B, Committed, Option<NodeMap>), Diagnostic> {
        if self.scratch {
            return Err(Diagnostic::new(
                BIT0008,
                "a scratch session keeps no record of its edits and cannot be committed",
            ));
        }
        if self.full {
            return Err(Diagnostic::new(
                BIT0002,
                format!("a Bit IR holds at most {} nodes", self.limit),
            ));
        }
        // nothing is written below until every check has passed
        self.check_open_state()?;
        let (made_local, made_row, n_rows) = self.made_rows(par);
        self.ir().room(n_rows)?;
        let n_made = self.n_made as usize;
        let discarded = u32::try_from(n_made).unwrap_or(u32::MAX) - n_rows;
        let kill = self.rows_to_kill(par)?;
        let fanin_edits = self.edited_operands(par, &made_row)?;
        let new_rows = self.new_rows(par, &made_local, &made_row, n_rows)?;
        let slot_edits = self.edited_slots(par, &made_row)?;
        let (shifts, lost) = self.role_moves(par, &made_row);
        let killed = u32::try_from(kill.len()).unwrap_or(u32::MAX);
        let order = if compact {
            self.session_order(par, &made_row)
        } else {
            Vec::new()
        };
        // write: a commit with compaction works on a clone of the value (the columns are shared
        // until written) and puts it in place only when the compaction has passed, so an error
        // of any check leaves the value as it was
        let BitBody {
            mut ir,
            module,
            base,
            ..
        } = self;
        let plan = Writes {
            module,
            base,
            n_rows,
            kill: &kill,
            fanin_edits: &fanin_edits,
            slot_edits: &slot_edits,
            new_rows: &new_rows,
            shifts: &shifts,
            lost: &lost,
        };
        let (moved, roles_dropped, map) = if compact {
            let mut work: BitIr = ir.borrow().clone();
            let (moved, roles_dropped) = plan.write(par, &mut work);
            let map = work.compact_rows(par, module, order)?;
            *ir.borrow_mut() = work;
            (moved, roles_dropped, Some(map))
        } else {
            let (moved, roles_dropped) = plan.write(par, ir.borrow_mut());
            (moved, roles_dropped, None)
        };
        let roles_pruned = map.as_ref().map_or(0, |m| {
            u32::try_from(m.roles_pruned().len()).unwrap_or(u32::MAX)
        });
        Ok((
            ir,
            Committed {
                killed,
                made: n_rows,
                discarded,
                moved,
                roles_dropped,
                roles_pruned,
            },
            map,
        ))
    }

    /// Fails for a node that is still a buffer or floating at commit.
    fn check_open_state(&self) -> Result<(), Diagnostic> {
        let mut special = self.special.clone();
        special.sort_unstable();
        special.dedup();
        for &l in &special {
            let e = self.ops[l as usize];
            if is_open_state(e) {
                return Err(bit0101(format!(
                    "local node {l} is still {:?} at commit; propagate the buffers first",
                    decode_special(e[0], e[1])
                )));
            }
        }
        Ok(())
    }

    /// The local id of every gate made, the row of each (`u32::MAX` for one that is dead) and
    /// the number of rows made. The rows are numbered by a count for each block and a scan over
    /// the blocks.
    fn made_rows<P: Par>(&self, par: &P) -> (Vec<u32>, Vec<u32>, u32) {
        let n_made = self.n_made as usize;
        let bounds = block_bounds(n_made, BLOCK);
        let made_local: Vec<u32> = match &self.ident {
            Ident::Runs { n_open, .. } => {
                let mut v = vec![0u32; n_made];
                par.parts_mut(&mut v, &bounds, |b, dst| {
                    for (i, x) in dst.iter_mut().enumerate() {
                        *x = n_open + (b * BLOCK + i) as u32;
                    }
                });
                v
            }
            Ident::Dense(_) => self.made_at.clone(),
        };
        let alive = |k: usize| {
            let l = made_local[k];
            l != u32::MAX && self.ops[l as usize][0] < NOGATE
        };
        let counts: Vec<u32> = par.map(bounds.len() - 1, |b| {
            (bounds[b]..bounds[b + 1]).filter(|&k| alive(k)).count() as u32
        });
        let mut start = Vec::with_capacity(counts.len());
        let mut n_rows = 0u32;
        for c in &counts {
            start.push(n_rows);
            n_rows += c;
        }
        let mut made_row = vec![u32::MAX; n_made];
        par.parts_mut(&mut made_row, &bounds, |b, dst| {
            let mut r = self.base + start[b];
            for (i, x) in dst.iter_mut().enumerate() {
                if alive(bounds[b] + i) {
                    *x = r;
                    r += 1;
                }
            }
        });
        (made_local, made_row, n_rows)
    }

    /// The rows of the IR that die, sorted; fails for a row that is not a gate.
    fn rows_to_kill<P: Par>(&self, par: &P) -> Result<Vec<u32>, Diagnostic> {
        let died = sort_dedup_par(par, self.died.clone());
        let from_died: Vec<Vec<u32>> = par.map(died.len().div_ceil(BLOCK), |b| {
            died[b * BLOCK..((b + 1) * BLOCK).min(died.len())]
                .iter()
                .filter_map(|&l| {
                    let g = self.ident.get(l);
                    (self.ops[l as usize] == [NOGATE, DEAD] && g & MADE == 0).then_some(g)
                })
                .collect()
        });
        let mut kill = join(par, &from_died);
        kill.extend(self.dropped.iter().copied().filter(|&g| g & MADE == 0));
        let kill = sort_dedup_par(par, kill);
        let ir: &BitIr = self.ir.borrow();
        let parts: Vec<Result<Vec<u32>, Diagnostic>> = par.map(kill.len().div_ceil(BLOCK), |b| {
            let mut v = Vec::new();
            for &g in &kill[b * BLOCK..((b + 1) * BLOCK).min(kill.len())] {
                if !*ir.nodes.alive.get(g) {
                    continue;
                }
                if !matches!(ir.nodes.kind.get(g), NodeKind::And | NodeKind::Xor) {
                    return Err(bit0101(format!("row {g} is not a gate and cannot die")));
                }
                v.push(g);
            }
            Ok(v)
        });
        let mut out = Vec::with_capacity(kill.len());
        for p in parts {
            out.extend(p?);
        }
        Ok(out)
    }

    /// The operands of the rows that were edited, by row; fails for a row that changed its kind
    /// or reads a dead node.
    fn edited_operands<P: Par>(
        &self,
        par: &P,
        made_row: &[u32],
    ) -> Result<Vec<(u32, [u32; 2])>, Diagnostic> {
        let ir: &BitIr = self.ir.borrow();
        let touched = sort_dedup_par(par, self.touched.clone());
        let parts: Vec<Result<RowEdits, Diagnostic>> =
            par.map(touched.len().div_ceil(BLOCK), |b| {
                let mut v = Vec::new();
                for &l in &touched[b * BLOCK..((b + 1) * BLOCK).min(touched.len())] {
                    let g = self.ident.get(l);
                    let [a, c] = self.ops[l as usize];
                    if g & MADE != 0 || a >= NOGATE {
                        continue;
                    }
                    let xor = a > c || (a == c && self.tie_is_xor(l));
                    let want = if xor { NodeKind::Xor } else { NodeKind::And };
                    if *ir.nodes.kind.get(g) != want {
                        return Err(bit0101(format!(
                            "row {g} is {:?} and the session made it {want:?}: a row keeps its kind",
                            ir.nodes.kind.get(g)
                        )));
                    }
                    self.check_reads(g, a)?;
                    self.check_reads(g, c)?;
                    v.push((g, self.row_lits(l, made_row)));
                }
                Ok(v)
            });
        let mut edits = Vec::new();
        for p in parts {
            edits.extend(p?);
        }
        Ok(sort_par(par, edits))
    }

    /// The rows made that are alive, in the order they were made: operands, tag and origin.
    fn new_rows<P: Par>(
        &self,
        par: &P,
        made_local: &[u32],
        made_row: &[u32],
        n_rows: u32,
    ) -> Result<Vec<NewRow>, Diagnostic> {
        let n_made = self.n_made as usize;
        let parts: Vec<Result<Vec<NewRow>, Diagnostic>> = par.map(n_made.div_ceil(BLOCK), |b| {
            let mut v = Vec::new();
            for k in b * BLOCK..((b + 1) * BLOCK).min(n_made) {
                if made_row[k] == u32::MAX {
                    continue;
                }
                let l = made_local[k];
                let row = made_row[k];
                let [a, c] = self.ops[l as usize];
                let kind = if a > c { NodeKind::Xor } else { NodeKind::And };
                self.check_reads(row, a)?;
                self.check_reads(row, c)?;
                v.push((
                    self.row_lits(l, made_row),
                    kind,
                    self.tags.get(l),
                    self.origins
                        .binary_search_by_key(&(k as u32), |e| e.0)
                        .map_or(0, |i| self.origins[i].1),
                ));
            }
            Ok(v)
        });
        let mut rows: Vec<NewRow> = Vec::with_capacity(n_rows as usize);
        for p in parts {
            rows.extend(p?);
        }
        Ok(rows)
    }

    /// The slots that were set to a driver that differs from the IR, sorted.
    fn edited_slots<P: Par>(
        &self,
        par: &P,
        made_row: &[u32],
    ) -> Result<Vec<(Slot, u32)>, Diagnostic> {
        let ir: &BitIr = self.ir.borrow();
        let sd = sort_dedup_par(par, self.slot_dirty.clone());
        let parts: Vec<Result<Vec<(Slot, u32)>, Diagnostic>> =
            par.map(sd.len().div_ceil(BLOCK), |b| {
                let mut v = Vec::new();
                for &s in &sd[b * BLOCK..((b + 1) * BLOCK).min(sd.len())] {
                    let d = self.drv[s as usize];
                    self.check_reads(u32::MAX, d)?;
                    let raw = self.global(d, made_row);
                    let slot = self.slot_ir[s as usize];
                    if ir.read(slot) != raw {
                        v.push((slot, raw));
                    }
                }
                Ok(v)
            });
        let mut edits = Vec::new();
        for p in parts {
            edits.extend(p?);
        }
        Ok(sort_par(par, edits))
    }
}

/// What a commit writes, all of it checked.
struct Writes<'a> {
    module: BModuleId,
    base: u32,
    n_rows: u32,
    kill: &'a [u32],
    fanin_edits: &'a [(u32, [u32; 2])],
    slot_edits: &'a [(Slot, u32)],
    new_rows: &'a [NewRow],
    shifts: &'a [(Lit, Lit)],
    lost: &'a [Lit],
}

impl Writes<'_> {
    /// Writes the session into `irm` and returns the roles that moved and that were dropped.
    fn write<P: Par>(&self, par: &P, irm: &mut BitIr) -> (u32, u32) {
        set_par(par, &mut irm.nodes.fanin, self.fanin_edits);
        let kills: Vec<(u32, bool)> = self.kill.iter().map(|&g| (g, false)).collect();
        set_par(par, &mut irm.nodes.alive, &kills);
        write_slots(par, irm, self.slot_edits);
        let new_rows = self.new_rows;
        if !new_rows.is_empty() {
            irm.nodes
                .alive
                .extend(std::iter::repeat_n(true, new_rows.len()));
            irm.nodes.fanin.extend(new_rows.iter().map(|r| r.0));
            irm.nodes.kind.extend(new_rows.iter().map(|r| r.1));
            irm.nodes
                .module
                .extend(std::iter::repeat_n(self.module.raw(), new_rows.len()));
            irm.nodes.dp_region.extend(
                new_rows
                    .iter()
                    .map(|r| r.2.checked_sub(1).map(DpRegionId::new)),
            );
            irm.nodes.origin.extend(new_rows.iter().map(|r| r.3));
            if let Some(r) = irm.rows_mut(self.module.index()) {
                r.nodes.extend(self.base..self.base + self.n_rows);
            }
        }
        (irm.follow_arith(self.shifts), irm.drop_arith(self.lost))
    }
}

/// Writes the slot values (sorted by slot) in the columns that hold them.
pub(super) fn write_slots<P: Par>(par: &P, ir: &mut BitIr, edits: &[(Slot, u32)]) {
    let mut ctrl: Vec<(u32, [u32; 2])> = Vec::new();
    let (mut data, mut asyn, mut sync) = (Vec::new(), Vec::new(), Vec::new());
    let (mut cell, mut inst, mut port) = (Vec::new(), Vec::new(), Vec::new());
    let (mut en, mut tdata) = (Vec::new(), Vec::new());
    for &(s, v) in edits {
        match s {
            Slot::Fanin(..) => {}
            Slot::SeqCtrl(i, k) => {
                if ctrl.last().is_none_or(|e| e.0 != i) {
                    ctrl.push((i, *ir.seqs.ctrl.get(i)));
                }
                if let Some(e) = ctrl.last_mut() {
                    e.1[k] = v;
                }
            }
            Slot::SeqData(i) => data.push((i, v)),
            Slot::SeqAsync(i) => asyn.push((i, v)),
            Slot::SeqSync(i) => sync.push((i, v)),
            Slot::CellPin(i) => cell.push((i, v)),
            Slot::InstPin(i) => inst.push((i, v)),
            Slot::PortDriver(i) => port.push((i, v)),
            Slot::TriEn(i) => en.push((i, v)),
            Slot::TriData(i) => tdata.push((i, v)),
        }
    }
    set_par(par, &mut ir.seqs.ctrl, &ctrl);
    set_par(par, &mut ir.seqs.data, &data);
    set_par(par, &mut ir.seqs.async_, &asyn);
    set_par(par, &mut ir.seqs.sync, &sync);
    set_par(par, &mut ir.cells.pin_lit, &cell);
    set_par(par, &mut ir.insts.pin_lit, &inst);
    set_par(par, &mut ir.ports.driver, &port);
    set_par(par, &mut ir.tris.en, &en);
    set_par(par, &mut ir.tris.data, &tdata);
}
