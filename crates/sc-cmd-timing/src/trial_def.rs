//! The trial placement of `opt.buffer` as a DEF file (`def_out`): the placement the design rules
//! of the command were last checked on, for a timer outside the tool.
//!
//! The overlay lives beside a hierarchical design and the DEF writer takes a flat one, so the file
//! is made in a fork of the database ([`sc_db::Db::fork`]), never in the database of the command
//! (a transaction there, even a dropped one, would leave its names and IDs in the checkpoint): in
//! one transaction of the fork the overlay's die, rows and I/O pins are added, every live cell
//! gets its trial place (status `PLACED`), the keep markers are cleared so that every module
//! instance is expanded, and `sc_db::flatten` makes the flat design, which carries the place of
//! each cell to its flat cell named `path/local`. The existing writer
//! (`sc_cmd_io::def_file::write_def_file`) writes it as DEF 5.8. Nothing is committed and the
//! fork is dropped. Positions are those of the trial: the rounded output of the global placement
//! solver for the cells and the centroids for the buffers of the command, not legal and not on the
//! rows or the sites. The routing tracks are those `floorplan.init` makes on the trial die without
//! track rules: the LEF pitch and offset of every routing layer (`FLP0045`), which the trial's pin
//! slots use too.
//!
//! Serial and linear in the design (one flatten, one text), once per command; it is small next
//! to the trial placement the command runs before it. Memory: the flat cells and nets that
//! flatten adds to the fork (the other columns are shared copy-on-write), and the DEF text.

use sc_api::diag::Diagnostic;
use sc_core::id::{InstId, ModuleId};
use sc_core::names::NameLookup as _;
use sc_db::{Db, Design, MasterRef, PlaceStatus, PlacementOverlay};
use sc_def::Version;
use sc_io::def::SpecialViaForm;
use sc_opt::codes::{TRIAL_DEF_PLACED, TRIAL_DEF_UNPLACED};

use sc_cmd_io::def_file::write_def_file;

/// The first part of a floorplan or placement that `design` already has, or `None`. The trial
/// placement file holds the trial floorplan and placement only (`OPT0037`).
pub(super) fn existing_floorplan(d: &Design) -> Option<String> {
    let any = |n: u32, alive: &dyn Fn(u32) -> bool| (0..n).any(alive);
    if d.die.is_some() {
        return Some("a die".into());
    }
    if any(d.rows.len(), &|i| *d.rows.alive.get(i)) {
        return Some("rows".into());
    }
    if any(d.tracks.len(), &|i| *d.tracks.alive.get(i)) {
        return Some("tracks".into());
    }
    if any(d.io_pins.len(), &|i| *d.io_pins.alive.get(i)) {
        return Some("I/O pins".into());
    }
    if any(d.blockages.len(), &|i| *d.blockages.alive.get(i)) {
        return Some("blockages".into());
    }
    if any(d.regions.len(), &|i| *d.regions.alive.get(i)) {
        return Some("regions".into());
    }
    if any(d.segs.len(), &|i| *d.segs.alive.get(i)) || any(d.vias.len(), &|i| *d.vias.alive.get(i))
    {
        return Some("routing".into());
    }
    (0..d.insts.len())
        .find(|&i| *d.insts.alive.get(i) && *d.insts.status.get(i) != PlaceStatus::Unplaced)
        .map(|i| format!("the placed instance `{}`", d.name(*d.insts.name.get(i))))
}

/// `OPT0037` for a design with a floorplan or placement.
pub(super) fn check_unplaced(d: &Design) -> Result<(), Diagnostic> {
    match existing_floorplan(d) {
        None => Ok(()),
        Some(what) => Err(Diagnostic::new(
            TRIAL_DEF_PLACED,
            format!(
                "`def_out` writes the trial floorplan and placement, but the design already has \
                 {what}"
            ),
        )),
    }
}

/// Writes the design of `db` on the trial placement `ov` as DEF 5.8 to `out` and returns the
/// notes of the track rules and of the writer. `db` is not changed.
///
/// # Errors
/// `OPT0038` for a cell without a trial place, the track rule errors (`FLP0047`), the errors of
/// the database calls and of `flatten` (`DB*`), and those of the DEF writer and the file
/// (`DEF*`, `IO0002`).
pub fn write_trial_def(
    db: &Db,
    ov: &PlacementOverlay,
    out: &str,
) -> Result<Vec<Diagnostic>, Diagnostic> {
    let mut notes = Vec::new();
    let mut fork = db.fork();
    let mut t = fork.begin();
    t.set_die(Some(ov.die()))?;
    for r in ov.rows() {
        t.add_row(&r.name, &r.site, r.origin, r.orient, r.count, r.step);
    }
    // The tracks of `floorplan.init` without track rules, on the trial die.
    if let Some(libs) = t.design().libs.clone() {
        let rules = sc_floorplan::tracks::rules(&libs, None)?;
        notes.extend(rules.notes);
        let (planned, plan_notes) = sc_floorplan::tracks::plan(&libs, ov.die(), &rules.rules);
        notes.extend(plan_notes);
        sc_floorplan::tracks::add_tracks(&mut t, &planned)?;
    }
    for p in ov.io() {
        let pin = t.add_io_pin(p.port)?;
        t.set_io_pin_shape(pin, p.layer, p.shape)?;
        t.place_io_pin(pin, p.at, p.orient, PlaceStatus::Placed)?;
    }
    // The live cells, looked up in the overlay (which may have more slots than the design).
    let d = t.design().clone();
    for i in 0..d.insts.len() {
        if !*d.insts.alive.get(i) || !matches!(d.insts.master.get(i), MasterRef::LibCell(_)) {
            continue;
        }
        let id = InstId::new(i);
        if let Some(pl) = ov.inst_place(id) {
            t.place(id, pl.at, pl.orient, PlaceStatus::Placed)?;
        }
    }
    // Every module instance is expanded: OpenROAD's `link_design` flattens them all too.
    sc_db::clear_blocks(&mut t)?;
    sc_db::flatten(&mut t)?;
    let f = t.design();
    let top = f.top.map(ModuleId::raw);
    for i in 0..f.insts.len() {
        if *f.insts.alive.get(i)
            && Some(f.insts.parent.get(i).raw()) == top
            && matches!(f.insts.master.get(i), MasterRef::LibCell(_))
            && *f.insts.status.get(i) == PlaceStatus::Unplaced
        {
            return Err(Diagnostic::new(
                TRIAL_DEF_UNPLACED,
                format!(
                    "the cell `{}` has no place in the trial placement",
                    f.name(*f.insts.name.get(i))
                ),
            ));
        }
    }
    notes.extend(write_def_file(
        f,
        Version::V5_8,
        SpecialViaForm::Via,
        out,
        None,
    )?);
    Ok(notes)
}
