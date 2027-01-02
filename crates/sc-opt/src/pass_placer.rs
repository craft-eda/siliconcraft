//! The placement of the cells of each pass of the phase `setup` of `optimize` as an analysis of the manager:
//! one model of the design for the command, leased for its whole run.
//!
//! The model is patched by its writer (`add`, `remove`, `refresh`, `place`), so it never syncs
//! from the log: a value that comes back is built again at the next request.

use craft_api::diag::Diagnostic;
use craft_core::geom::{Orient, Point, manhattan};
use craft_core::id::{Epoch, InstId};
use craft_db::{Db, PlaceStatus};
use craft_kernel::{Analysis, Env, Refresh, Rollback, map_range};
use sc_place::{ObjSrc, PlaceModel, Scope, Window, check, hpwl, legalize};

use crate::codes::{PASS_PLACEMENT_ILLEGAL, PASS_START_ILLEGAL, WINDOW_RESULT_ILLEGAL};

/// Whether the committed placement of `db` is legal: on rows and sites without overlap. One
/// model build and one linear check, with no note; the passes that place their cells build
/// their own model.
///
/// # Errors
/// The errors of the model build but `PLC0001` (no row: not legal), and `PLC` for a shared module.
pub fn design_is_legal(db: &Db, env: &Env) -> Result<bool, Diagnostic> {
    let snap = db.snapshot();
    let model = match PlaceModel::build(&snap, &env.job) {
        Ok((model, _notes)) => model,
        // A design with no row has no site to sit on: it is not legal.
        Err(e) if e.code().as_str() == sc_place::codes::NO_ROWS.as_str() => return Ok(false),
        Err(e) => return Err(e),
    };
    Ok(check(&model, &model.objs.at, &model.objs.orient).is_legal())
}

/// One placed cell: where it was and where it is now.
#[derive(Clone, Debug)]
pub struct Moved {
    pub inst: InstId,
    pub name: String,
    pub from: Point,
    pub from_orient: Orient,
    pub to: Point,
    pub to_orient: Orient,
}

impl Moved {
    /// The rectilinear distance between `from` and `to` in database units.
    #[must_use]
    pub fn dist(&self) -> i64 {
        manhattan(self.from, self.to)
    }
}
/// Whether `d` is the cancel or the budget of the job.
#[must_use]
pub fn is_job_error(d: &Diagnostic) -> bool {
    let c = d.code().as_str();
    c == craft_kernel::codes::CANCELLED.as_str() || c == craft_kernel::codes::BUDGET.as_str()
}

/// The placement of the cells of each pass of the phase `setup` of `optimize`: one model of the design for
/// the command, kept up to date with the cells the passes resize and move (`PlaceModel::refresh`,
/// which costs the pins of those cells), so a pass places its own cells on the design it is
/// judged on, and what the pass sees is what is kept. The flagged cells and their neighbours
/// go through the window scope of `place.legalize` (Abacus in a window, the changed cells with
/// the larger weight, the cells of a live clock tree held), as the placement at the end of
/// `opt.repair_design` does, only per pass. When the design is not legal at the start (checked
/// once, linear in the design) the window precondition fails, the note `OPT0119` says so once,
/// and the cells of a pass go to free sites with no other cell moving (`Scope::Only`); a window
/// placement of a pass that fails falls back the same way for that pass (`OPT0056`).
///
/// Cost of a pass: the flags of the pass (one per object, set for its cells), the window
/// placement, which scans the object arrays in parallel to find the cells of its windows and
/// copies the positions, and the scan for the neighbours that moved, in parallel chunks: memory
/// bound and linear in the objects, no net or pin is read. The window work is sized by the
/// window cells, and each window task checks its own result (`PLC0604`); the refresh costs the
/// pins of the moved cells. The model and the clock tree flags are built once per command, and
/// the whole placement is checked once at the end (`finish`).
///
/// A buffer a pass inserts (the split of a load) becomes an object of the model before the
/// placement of the pass (`add`, `PlaceModel::insert_insts`: at its place in instance order,
/// before the ports) and is placed with the resized cells, so the pass is judged on the placed
/// buffer too; an undone pass takes its object out again (`remove`). The module prefixes for the
/// names of new objects are read once per command (a split makes no module).
pub struct PassPlacer {
    model: PlaceModel,
    held: Vec<bool>,
    window: bool,
    /// The path prefix of each module, as the model names its objects.
    prefix: Vec<Option<String>>,
    /// The places of the pins of the ports in the nets of the model.
    ports: sc_place::PortPins,
    epoch: Epoch,
    /// The cells a pass deleted that the model still has (see `take_out`).
    ghosts: std::collections::BTreeMap<InstId, (bool, bool)>,
    /// The cells the model changed since each open mark of the journal, newest last.
    frames: Vec<(u64, Frame)>,
}

/// What the model took in since a mark: the buffers it added and the cells it read again.
#[derive(Default)]
struct Frame {
    inserted: Vec<InstId>,
    touched: Vec<InstId>,
    /// The cells a pass deleted (a buffer taken out), put back by an undo.
    removed: Vec<InstId>,
}

/// The objects one task of the scan for the neighbours of a pass takes.
const SCAN_CHUNK: usize = 4096;

/// What the placement of one pass did.
pub struct PassPlaced {
    /// The flagged cells, with their moves.
    pub cells: Vec<Moved>,
    /// The other cells that moved.
    pub neighbours: Vec<Moved>,
    /// Whether a transaction was committed.
    pub did: bool,
}

impl PassPlaced {
    /// The moves of every cell whose place the pass changed, the flagged cells first.
    #[must_use]
    pub fn touched_moves(self) -> Vec<Moved> {
        self.cells
            .into_iter()
            .chain(self.neighbours)
            .filter(|c| c.to != c.from || c.to_orient != c.from_orient)
            .collect()
    }
}

/// The notes of the placer that an earlier pass of the same command has raised. They are
/// raised once per command, so the placer of a pass that runs again leaves them out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlacerNotes {
    /// The notes of the build of the placement model.
    pub model: bool,
    /// The note of a placement that is not legal at the start (`OPT0119`).
    pub start: bool,
}

/// What a pass asks the placer for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlacerScope {
    /// The command the value serves.
    pub label: &'static str,
    /// What an earlier pass of the same command has raised.
    pub noted: PlacerNotes,
}

impl PassPlacer {
    /// The model of the committed design and the check of its legality, with the note
    /// `OPT0119` when the design is not legal.
    ///
    /// # Errors
    /// The errors of the model build and `PLC` for a shared module.
    pub fn new(db: &Db, env: &mut Env) -> Result<Self, Diagnostic> {
        Self::with_notes(db, env, PlacerNotes::default())
    }

    /// What the command has raised once this placer is built, for the pass that runs after
    /// it: the notes of the model, and the note of the start when the design was not legal.
    #[must_use]
    pub fn notes_after(&self, before: PlacerNotes) -> PlacerNotes {
        PlacerNotes {
            model: true,
            start: before.start || !self.window,
        }
    }

    /// [`PassPlacer::new`] without the notes in `raised`, which an earlier pass of the command
    /// raised: the notes of the model build, and `OPT0119`. A design that is not legal is
    /// placed in the same way with or without its note.
    fn with_notes(db: &Db, env: &mut Env, raised: PlacerNotes) -> Result<Self, Diagnostic> {
        let snap = db.snapshot();
        let (model, notes) = PlaceModel::build(&snap, &env.job)?;
        if !raised.model {
            for n in notes {
                env.emit(n);
            }
        }
        let tree = sc_ctree::tree_cells(&snap.design);
        let held: Vec<bool> = model
            .objs
            .src
            .iter()
            .map(|src| matches!(src, ObjSrc::Inst(i) if tree.binary_search(i).is_ok()))
            .collect();
        let report = check(&model, &model.objs.at, &model.objs.orient);
        let window = report.is_legal();
        if !window && !raised.start {
            env.emit(Diagnostic::new(
                PASS_START_ILLEGAL,
                format!(
                    "the design is not legal at the start, the cells of each pass are placed with no other cell moving: {}",
                    report.summary()
                ),
            ));
        }
        // The build of the model has walked the same hierarchy and refuses a shared module
        // first, with the same code.
        let prefix = craft_db::hier::module_prefixes_or_diagnostic(&snap.design)?;
        let ports = model.port_pins();
        Ok(Self {
            model,
            held,
            window,
            prefix,
            ports,
            epoch: snap.epoch,
            ghosts: std::collections::BTreeMap::new(),
            frames: Vec::new(),
        })
    }

    /// Adds the live buffers `insts` that the commit just made as objects of the model, at
    /// their committed places (`PlaceModel::insert_insts`); they are placed by the next `place`
    /// that names them. Costs the pins of the buffers and a pass over the pins of the nets.
    ///
    /// # Errors
    /// The errors of the model and of the database.
    pub fn add(&mut self, db: &Db, insts: &[InstId]) -> Result<(), Diagnostic> {
        self.insert(db, insts, true)
    }

    /// Notes that a commit deleted the cells `insts` (a buffer taken out). The model cannot
    /// take an object of its build out, so the cell stays in it as a ghost that occupies its
    /// place and that the self-check of [`PassPlacer::finish`] leaves out; an undo of the commit
    /// makes it a cell again ([`Rollback`]).
    pub fn take_out(&mut self, insts: &[InstId]) {
        for &i in insts {
            let held = self.model.obj_of(i).map(|o| {
                // No size: the ghost takes no site, and no legalisation moves it.
                self.model.objs.w[o] = 0;
                self.model.objs.h[o] = 0;
                let movable = std::mem::replace(&mut self.model.objs.movable[o], false);
                (std::mem::replace(&mut self.held[o], true), movable)
            });
            self.ghosts.insert(i, held.unwrap_or((false, false)));
        }
        if let Some((_, f)) = self.frames.last_mut() {
            f.removed.extend_from_slice(insts);
        }
    }

    fn insert(&mut self, db: &Db, insts: &[InstId], record: bool) -> Result<(), Diagnostic> {
        if insts.is_empty() {
            return Ok(());
        }
        let snap = db.snapshot();
        let d = &snap.design;
        let named: Vec<(InstId, std::sync::Arc<str>)> = insts
            .iter()
            .filter(|i| i.raw() < d.insts.len() && d.insts.is_alive(**i))
            .filter_map(|&i| {
                let base = self
                    .prefix
                    .get(d.insts.parent.get(i.raw()).index())?
                    .as_deref()?;
                let local = d.inst_name(i);
                let name: std::sync::Arc<str> = if base.is_empty() {
                    std::sync::Arc::from(&*local)
                } else {
                    std::sync::Arc::from(format!("{base}{local}"))
                };
                Some((i, name))
            })
            .collect();
        let objs = self.model.insert_insts(&snap, &named, &self.ports)?;
        // The objects are in ascending order, so each goes to its final index.
        for o in objs {
            self.held.insert(o, false);
        }
        if record && let Some((_, f)) = self.frames.last_mut() {
            f.inserted.extend_from_slice(insts);
        }
        Ok(())
    }

    /// Takes the objects of the buffers `insts` (added by `add`) out of the model again, for a
    /// pass that was undone.
    pub fn remove(&mut self, insts: &[InstId]) {
        let mut objs: Vec<usize> = insts.iter().filter_map(|&i| self.model.obj_of(i)).collect();
        objs.sort_unstable();
        objs.dedup();
        for &o in objs.iter().rev() {
            self.held.remove(o);
        }
        self.model.remove_insts(insts, &self.ports);
    }

    /// Database units per micron of the model.
    #[must_use]
    pub fn dbu_per_um(&self) -> u32 {
        self.model.dbu_per_um
    }

    /// Reads the cells `insts` again from the committed design (after a resize or an undo).
    ///
    /// # Errors
    /// The errors of the model and of the database.
    pub fn refresh(&mut self, db: &Db, insts: &[InstId]) -> Result<(), Diagnostic> {
        let snap = db.snapshot();
        self.model.refresh(&snap, insts)
    }

    /// Places the cells `cells` (resized by the commit just made, which the model reads first)
    /// in one transaction when one moved, and keeps the model at the new places.
    #[allow(
        clippy::too_many_lines,
        reason = "the placement of a pass, its moves and its commit in order"
    )]
    ///
    /// # Errors
    /// The errors of the legalisation and of the commit.
    pub fn place(
        &mut self,
        db: &mut Db,
        env: &mut Env,
        cells: &[InstId],
        label: &str,
    ) -> Result<PassPlaced, Diagnostic> {
        if cells.is_empty() {
            return Ok(PassPlaced {
                cells: Vec::new(),
                neighbours: Vec::new(),
                did: false,
            });
        }
        self.refresh(db, cells)?;
        if let Some((_, f)) = self.frames.last_mut() {
            f.touched.extend_from_slice(cells);
        }
        let m = &self.model;
        let mut flags = vec![false; m.objs.len()];
        for &c in cells {
            if let Some(o) = m.obj_of(c).filter(|&o| m.objs.movable[o]) {
                flags[o] = true;
            }
        }
        let (pos, orient) = if self.window {
            let scope = Scope::Window {
                changed: &flags,
                held: &self.held,
                window: Window::proposed(m.dbu_per_um.max(1)),
            };
            match legalize(m, &m.objs.at, scope, &env.job) {
                Ok((pos, orient, stats)) => {
                    for n in stats.notes() {
                        env.emit(n);
                    }
                    (pos, orient)
                }
                Err(e) if is_job_error(&e) => return Err(e),
                Err(e) => {
                    env.emit(Diagnostic::new(
                        WINDOW_RESULT_ILLEGAL,
                        format!(
                            "window result not legal, placed with only the changed cells: {}: {}",
                            e.code().as_str(),
                            e.message
                        ),
                    ));
                    let (pos, orient, _) = legalize(m, &m.objs.at, Scope::Only(&flags), &env.job)?;
                    (pos, orient)
                }
            }
        } else {
            let (pos, orient, _) = legalize(m, &m.objs.at, Scope::Only(&flags), &env.job)?;
            (pos, orient)
        };
        let mk = |i: usize, inst: InstId| Moved {
            inst,
            name: m.objs.name[i].to_string(),
            from: m.objs.at[i],
            from_orient: m.objs.orient[i],
            to: pos[i],
            to_orient: orient[i],
        };
        let mut placed: Vec<Moved> = Vec::new();
        for &c in cells {
            if let Some(o) = m.obj_of(c).filter(|&o| flags[o]) {
                placed.push(mk(o, c));
            }
        }
        // The neighbours: the movable unflagged cells whose place changed, found in parallel
        // chunks of the object arrays and kept in object order.
        let n = m.objs.len();
        let chunks = n.div_ceil(SCAN_CHUNK);
        let found = map_range(chunks, |k| {
            let lo = k * SCAN_CHUNK;
            (lo..n.min(lo + SCAN_CHUNK))
                .filter(|&i| {
                    matches!(m.objs.src[i], ObjSrc::Inst(_))
                        && !flags[i]
                        && m.objs.movable[i]
                        && (pos[i] != m.objs.at[i] || orient[i] != m.objs.orient[i])
                })
                .collect::<Vec<usize>>()
        });
        let neighbours: Vec<Moved> = found
            .into_iter()
            .flatten()
            .filter_map(|i| match m.objs.src[i] {
                ObjSrc::Inst(inst) => Some(mk(i, inst)),
                ObjSrc::Port(_) => None,
            })
            .collect();
        let moved = |c: &&Moved| c.to != c.from || c.to_orient != c.from_orient;
        let did = placed.iter().chain(&neighbours).any(|c| moved(&c));
        if did {
            let mut t = db.begin();
            for c in placed.iter().chain(&neighbours).filter(moved) {
                if let Err(e) = t.place(c.inst, c.to, c.to_orient, PlaceStatus::Placed) {
                    drop(t);
                    return Err(Diagnostic::from(e));
                }
            }
            let _ = t.commit(label);
            if let Some((_, f)) = self.frames.last_mut() {
                f.touched.extend(
                    placed
                        .iter()
                        .chain(&neighbours)
                        .filter(moved)
                        .map(|c| c.inst),
                );
            }
            for c in placed.iter().chain(&neighbours).filter(moved) {
                if let Some(o) = self.model.obj_of(c.inst) {
                    self.model.objs.at[o] = c.to;
                    self.model.objs.orient[o] = c.to_orient;
                }
            }
        }
        Ok(PassPlaced {
            cells: placed,
            neighbours,
            did,
        })
    }

    /// The self-check after the passes, once per command (linear, the cost of one model build,
    /// one check and one wirelength): a new model of the committed design must agree with the
    /// kept one in the size, place and orientation of every object, and its placement must be
    /// legal when the design was legal at the start (`OPT0117` otherwise). Returns the
    /// half-perimeter wirelength of the new model in database units, which reads the nets as
    /// they are after the swaps of the passes.
    ///
    /// # Errors
    /// The errors of the model and of the database.
    pub fn finish(&self, db: &Db, env: &Env) -> Result<f64, Diagnostic> {
        let snap = db.snapshot();
        let (fresh, _) = PlaceModel::build(&snap, &env.job)?;
        let (k, f) = (&self.model.objs, &fresh.objs);
        // The objects of the kept model without the ghosts of deleted cells.
        let ghost: std::collections::BTreeSet<usize> = self
            .ghosts
            .keys()
            .filter_map(|&i| self.model.obj_of(i))
            .collect();
        let live: Vec<usize> = (0..k.len()).filter(|i| !ghost.contains(i)).collect();
        let apart = (0..live.len().min(f.len())).find(|&j| {
            let i = live[j];
            k.src[i] != f.src[j]
                || k.w[i] != f.w[j]
                || k.h[i] != f.h[j]
                || k.at[i] != f.at[j]
                || k.orient[i] != f.orient[j]
        });
        if let Some(j) =
            apart.or_else(|| (live.len() != f.len()).then_some(live.len().min(f.len())))
        {
            let name = f
                .name
                .get(j)
                .or_else(|| live.get(j).and_then(|&i| k.name.get(i)))
                .map_or("", |n| &**n);
            return Err(Diagnostic::new(
                PASS_PLACEMENT_ILLEGAL,
                format!(
                    "the placement model of the passes differs from the committed design at `{name}`"
                ),
            ));
        }
        let report = check(&fresh, &fresh.objs.at, &fresh.objs.orient);
        if report.is_legal() || !self.window {
            return Ok(hpwl(&fresh, &fresh.objs.at, &fresh.objs.orient).dbu());
        }
        Err(Diagnostic::new(
            PASS_PLACEMENT_ILLEGAL,
            format!(
                "the placement after the passes is not legal: {}",
                report.summary()
            ),
        ))
    }
}

/// The frames follow the marks of the journal: a mark opens one, going back to a mark takes the
/// buffers added since it out of the model and reads the cells it changed again from the design
/// (the model then equals the design at the mark, which `finish` checks), and releasing a mark
/// hands its frame to the mark below.
impl Rollback for PassPlacer {
    fn on_mark(&mut self, id: u64) {
        self.frames.push((id, Frame::default()));
    }

    fn on_back_to(&mut self, id: u64, db: &Db) {
        let snap = db.snapshot();
        let d = &snap.design;
        let alive = |i: &InstId| i.raw() < d.insts.len() && d.insts.is_alive(*i);
        while let Some((fid, f)) = self.frames.pop() {
            let gone: Vec<InstId> = f.inserted.iter().copied().filter(|i| !alive(i)).collect();
            // An id that is free again may be given to a new cell: no ghost keeps it.
            for i in gone.iter().chain(f.removed.iter().filter(|i| !alive(i))) {
                self.ghosts.remove(i);
            }
            self.remove(&gone);
            // A deleted cell that the undo restored is a cell of the model again.
            let put_back: Vec<InstId> = f.removed.iter().copied().filter(alive).collect();
            for i in &put_back {
                if let (Some(was), Some(o)) = (self.ghosts.remove(i), self.model.obj_of(*i)) {
                    self.held[o] = was.0;
                    self.model.objs.movable[o] = was.1;
                }
            }
            let mut back: Vec<InstId> = f.touched.iter().copied().filter(alive).collect();
            back.extend(put_back);
            // A cell the model cannot read again shows as a difference in `finish`.
            let _ = self.model.refresh(&snap, &back);
            if fid == id {
                break;
            }
        }
    }

    fn on_release(&mut self, id: u64) {
        let Some(at) = self.frames.iter().position(|(fid, _)| *fid == id) else {
            return;
        };
        let (_, f) = self.frames.remove(at);
        if let Some((_, below)) = at.checked_sub(1).and_then(|k| self.frames.get_mut(k)) {
            below.inserted.extend(f.inserted);
            below.touched.extend(f.touched);
            below.removed.extend(f.removed);
        }
    }
}

impl Analysis for PassPlacer {
    const NAME: &'static str = "pass_placer";
    const CROSSES_STEPS: bool = false;
    type Scope = PlacerScope;
    type Knobs = ();

    fn build(db: &Db, env: &mut Env, scope: &PlacerScope, (): &()) -> Result<Self, Diagnostic> {
        PassPlacer::with_notes(db, env, scope.noted)
    }

    fn epoch(&self) -> Epoch {
        self.epoch
    }

    /// Not counted: a value of this type never crosses a step, so no figure is reported.
    fn bytes(&self) -> u64 {
        0
    }

    /// The value serves one command, never a second one at the same epoch.
    fn current(&self, _: &craft_db::Snapshot) -> bool {
        false
    }

    /// The writer patches the model with the cells it resizes and places, so a value that comes
    /// back is built again.
    fn sync(&mut self, _: &Db, _: &mut Env) -> Result<Refresh, Diagnostic> {
        Ok(Refresh::Rebuild)
    }
}
