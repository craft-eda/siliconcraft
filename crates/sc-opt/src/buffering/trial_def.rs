//! The trial placement of the stage `buffer` as a DEF file (`def_out`): the placement the design rules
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

use crate::codes::TRIAL_DEF_PLACED;
use sc_api::diag::Diagnostic;
use sc_core::names::NameLookup as _;
use sc_db::{Design, PlaceStatus};

/// The first part of a floorplan or placement that `design` already has, or `None`. The trial
/// placement file holds the trial floorplan and placement only (`OPT0037`).
#[must_use]
pub fn existing_floorplan(d: &Design) -> Option<String> {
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
pub fn check_unplaced(d: &Design) -> Result<(), Diagnostic> {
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
