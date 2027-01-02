//! The trial placement of the stage `buffer` as a DEF file (`def_out`): the writer. The checks of the
//! design before the run (`OPT0037`) are `sc_opt::buffering::trial_def`; the run calls the writer
//! as a function it is given, because the DEF writer is in a command crate.
//!
//! The overlay lives beside a hierarchical design and the DEF writer takes a flat one, so the file
//! is made in a fork of the database ([`craft_db::Db::fork`]), never in the database of the command
//! (a transaction there, even a dropped one, would leave its names and IDs in the checkpoint): in
//! one transaction of the fork the overlay's die, rows and I/O pins are added, every live cell
//! gets its trial place (status `PLACED`), the keep markers are cleared so that every module
//! instance is expanded, and `craft_db::flatten` makes the flat design, which carries the place of
//! each cell to its flat cell named `path/local`. The existing writer
//! (`sc_cmd_io::def_file::write_def_file`) writes it as DEF 5.8. Nothing is committed and the
//! fork is dropped. The routing tracks are those `floorplan.init` makes on the trial die without
//! track rules; a layer whose LEF gives no default rule gets none (`FLP0173`).
//!
//! Serial and linear in the design (one flatten, one text), once per command. Memory: the flat
//! cells and nets that flatten adds to the fork, and the DEF text.

use craft_api::diag::Diagnostic;
use craft_core::id::{InstId, ModuleId};
use craft_db::{Db, MasterRef, PlaceStatus, PlacementOverlay};
use sc_def::Version;
use sc_floorplan::tracks::masks::{SiteRow, assign_or_leave_out};
use sc_io::def::SpecialViaForm;
use sc_opt::codes::TRIAL_DEF_UNPLACED;

use sc_cmd_io::def_file::write_def_file;

/// Writes the design of `db` on the trial placement `ov` as DEF 5.8 to `out` and returns the
/// notes of the track rules and of the writer. `db` is not changed.
///
/// # Errors
/// `OPT0038` for a cell without a trial place, the errors of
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
        let rules = sc_floorplan::tracks::trial_rules(&libs);
        notes.extend(rules.notes);
        let (mut planned, plan_notes) = sc_floorplan::tracks::plan(&libs, ov.die(), &rules.rules);
        notes.extend(plan_notes);
        let rows: Vec<SiteRow<'_>> = ov
            .rows()
            .iter()
            .map(|r| SiteRow {
                site: &r.site,
                origin: r.origin,
                orient: r.orient,
                count: r.count,
                step: r.step,
            })
            .collect();
        notes.extend(assign_or_leave_out(&libs, &rows, &mut planned));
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
    craft_db::clear_blocks(&mut t)?;
    craft_db::flatten(&mut t)?;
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
                    f.inst_name(i)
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
