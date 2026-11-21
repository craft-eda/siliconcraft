//! The buffers `opt.buffer` may insert.

use sc_api::diag::Diagnostic;
use sc_core::id::LibCellId;
use sc_db::LibSet;
use sc_db::library::{Master, Site};
use sc_synth::DontUse;

use crate::edit::buffer_pins;

use crate::codes::{NO_BUFFER, NOT_A_BUFFER, NOT_A_CELL, SKIP_BUFFER_SITES};

/// Why a buffer is left out of the list, if it is.
fn excluded(m: &Master, dont_use: &DontUse) -> Option<&'static str> {
    if dont_use.matches(&m.name) {
        Some("a pattern of `synth.dont_use` matches it")
    } else if m.dont_use {
        Some("its Liberty `dont_use` flag is set")
    } else if m.seq.is_some() {
        Some("it is sequential")
    } else if !m.special.is_empty() {
        Some("it is a special-purpose cell")
    } else if !m.area_um2.is_some_and(f64::is_finite) {
        Some("it has no area")
    } else {
        None
    }
}

/// The usable buffers: the entries of `listed` (in that order, each once), or, for an empty
/// list, every buffer of the library set in library order. A cell is left out when a pattern of
/// `dont_use` matches it, its Liberty `dont_use` flag is set, it is sequential or a
/// special-purpose cell, or it has no area.
///
/// # Errors
/// `OPT0002` for each entry that is no cell of the set, `OPT0020` for each entry that is no
/// buffer; if there are none of these, `OPT0001` when the result is empty.
pub fn usable_buffers(
    libs: &LibSet,
    listed: &[String],
    dont_use: &DontUse,
) -> Result<Vec<LibCellId>, Vec<Diagnostic>> {
    let mut errors = Vec::new();
    let mut out: Vec<LibCellId> = Vec::new();
    let mut left_out: Vec<String> = Vec::new();
    if listed.is_empty() {
        for i in 0..libs.cell_count() {
            let id = LibCellId::new(i);
            let m = libs.master(id);
            if buffer_pins(m).is_none() {
                continue;
            }
            match excluded(m, dont_use) {
                None => out.push(id),
                Some(why) => left_out.push(format!("`{}`: {why}", m.name)),
            }
        }
    } else {
        for (pos, name) in listed.iter().enumerate() {
            let Some(id) = libs.cell(name) else {
                errors.push(Diagnostic::new(
                    NOT_A_CELL,
                    format!("`opt.buffers` entry {pos} `{name}` is not a cell of the library set"),
                ));
                continue;
            };
            let m = libs.master(id);
            if buffer_pins(m).is_none() {
                errors.push(Diagnostic::new(
                    NOT_A_BUFFER,
                    format!(
                        "`opt.buffers` entry {pos} `{name}` is not a buffer: it needs one input \
                         and one output that copies it"
                    ),
                ));
                continue;
            }
            match excluded(m, dont_use) {
                None if !out.contains(&id) => out.push(id),
                None => {}
                Some(why) => left_out.push(format!("`{name}`: {why}")),
            }
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    if out.is_empty() {
        let list = if listed.is_empty() {
            "the buffers of the library set".to_owned()
        } else {
            format!("`opt.buffers` = [{}]", listed.join(", "))
        };
        let why = if left_out.is_empty() {
            "the library set has no buffer".to_owned()
        } else {
            left_out.join("; ")
        };
        return Err(vec![Diagnostic::new(
            NO_BUFFER,
            format!("no usable buffer in {list}: {why}"),
        )]);
    }
    Ok(out)
}

/// The width of `m` in placement sites: its width over the width of its site, when the site
/// exists, has a width and divides the width of the cell exactly; `None` otherwise.
#[must_use]
pub fn width_in_sites(m: &Master, sites: &[Site]) -> Option<u32> {
    let site = sites.get(m.site?.index())?;
    let (w, sw) = (i64::from(m.size.x), i64::from(site.size.x));
    if w <= 0 || sw <= 0 || w % sw != 0 {
        return None;
    }
    u32::try_from(w / sw).ok()
}

/// The cost of each buffer of `cells` for the least-area buffering of a floor: its width in
/// sites. The cells that have none are left out, each with a note `OPT0096` that names the cell;
/// the order of `cells` is kept.
#[must_use]
pub fn site_widths(libs: &LibSet, cells: &[LibCellId]) -> (Vec<(LibCellId, u32)>, Vec<Diagnostic>) {
    let mut kept = Vec::new();
    let mut notes = Vec::new();
    for &c in cells {
        let m = libs.master(c);
        if let Some(w) = width_in_sites(m, libs.sites()) {
            kept.push((c, w));
        } else {
            let sw = m
                .site
                .and_then(|s| libs.sites().get(s.index()))
                .map_or_else(|| "no site".to_owned(), |s| s.size.x.to_string());
            notes.push(Diagnostic::new(
                SKIP_BUFFER_SITES,
                format!(
                    "buffer `{}` left out of the cost list: its width {} is not a whole \
                     number of sites (site width {sw})",
                    m.name, m.size.x
                ),
            ));
        }
    }
    (kept, notes)
}
