//! The buffers the stage `buffer` may insert.

use craft_api::diag::Diagnostic;
use craft_core::geom::Point;
use craft_core::id::LibCellId;
use craft_db::LibSet;
use craft_db::library::{Master, Site};
use sc_buffer::BufferCell;
use sc_synth::DontUse;
use sc_timing::Timer;
use sc_timing::drc::{DrcReady, GenericLimits};
use sc_timing::stage::{BufferTiming, pin_offset};

use crate::edit::buffer_pins;

use crate::codes::{
    NO_BUFFER, NOT_A_BUFFER, NOT_A_CELL, SKIP_BUFFER_AREA, SKIP_BUFFER_SITES, SKIP_BUFFER_TIMING,
};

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
    } else if m.low_power.is_decap == Some(true) {
        Some("it is a decoupling cell (`is_decap_cell`)")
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

/// The buffers that may be inserted, with what the timer knows of them.
pub struct Buf {
    pub cell: LibCellId,
    pub name: String,
    pub area: f64,
    pub timing: BufferTiming,
    /// Where its input and output pins are from the place of the cell (`stage::pin_offset`).
    pub in_off: Point,
    pub out_off: Point,
}

/// A cell of the buffer list with what the library and the timer know of it.
pub struct Cand {
    pub cell: LibCellId,
    pub name: String,
    pub area: Option<f64>,
    pub timing: Option<BufferTiming>,
    /// Where its input and output pins are from the place of the cell (`stage::pin_offset`),
    /// (0, 0) without `timing`.
    pub offs: (Point, Point),
}

/// The buffers that may be used, in list order, and a note for each cell left out: one without
/// a buffer arc for the timer (`OPT0029`) or without an area (`OPT0030`).
#[must_use]
pub fn usable(cands: Vec<Cand>) -> (Vec<Buf>, Vec<Diagnostic>) {
    let mut bufs = Vec::new();
    let mut notes = Vec::new();
    for c in cands {
        match (c.timing, c.area) {
            (Some(timing), Some(area)) => {
                bufs.push(Buf {
                    cell: c.cell,
                    name: c.name,
                    area,
                    in_off: c.offs.0,
                    out_off: c.offs.1,
                    timing,
                });
            }
            (None, _) => notes.push(Diagnostic::new(
                SKIP_BUFFER_TIMING,
                format!(
                    "buffer `{}` is left out: the timer has no buffer arc for it (one input, \
                     one output, one positive unate combinational arc)",
                    c.name
                ),
            )),
            (_, None) => notes.push(Diagnostic::new(
                SKIP_BUFFER_AREA,
                format!(
                    "buffer `{}` is left out: the library gives it no area",
                    c.name
                ),
            )),
        }
    }
    (bufs, notes)
}

/// The buffers of `ids` the timer sees as buffers and their widths in sites. A buffer whose
/// width is no whole number of sites has no width for the cost of the dynamic program; a split
/// does not use that cost, so it takes the width of one site. The notes for the cells left out
/// (`OPT0029`, `OPT0030`) are dropped: the callers read a list the command has already checked.
#[must_use]
pub fn buffer_set(tm: &Timer, libs: &LibSet, ids: &[LibCellId]) -> (Vec<Buf>, Vec<u32>) {
    let (bufs, _) = buffer_list(tm, libs, ids);
    let widths = bufs
        .iter()
        .map(|b| sites_of(libs, b.cell).unwrap_or(1))
        .collect();
    (bufs, widths)
}

/// The buffers that may be inserted this round: the cells of `ids` the timer sees as buffers.
#[must_use]
pub fn buffer_list(tm: &Timer, libs: &LibSet, ids: &[LibCellId]) -> (Vec<Buf>, Vec<Diagnostic>) {
    usable(
        ids.iter()
            .map(|&c| {
                let m = libs.master(c);
                let timing = tm.buffer_timing(sc_timing::Scenario(0), c);
                let off = |p: u16| pin_offset(m, usize::from(p));
                Cand {
                    cell: c,
                    name: m.name.clone(),
                    area: m.area_um2,
                    offs: timing.map_or_else(Default::default, |t| (off(t.in_pin), off(t.out_pin))),
                    timing,
                }
            })
            .collect(),
    )
}

/// The buffer cells of `bufs` (all, or the positions `only`) for the stage model on a net with
/// the generic limits `g`: the limits of their pins on that net, `widths` in sites.
#[must_use]
pub fn cells_of(
    tm: &DrcReady<'_>,
    g: &GenericLimits,
    bufs: &[Buf],
    widths: &[u32],
    only: Option<&[usize]>,
) -> Vec<BufferCell> {
    let inf = |v: Option<f64>| v.unwrap_or(f64::INFINITY);
    let make = |i: usize| {
        let b = &bufs[i];
        let li = tm.pin_limits(g, b.cell, b.timing.in_pin);
        let lo = tm.pin_limits(g, b.cell, b.timing.out_pin);
        BufferCell {
            cell: b.cell,
            name: b.name.clone(),
            area_um2: b.area,
            in_cap_ff: b.timing.in_cap_ff,
            in_fanout: b.timing.in_fanout_load.unwrap_or(1.0),
            in_max_trans: inf(li.max_transition),
            out_max_cap: inf(lo.max_cap),
            out_max_fanout: inf(lo.max_fanout),
            out_max_trans: inf(lo.max_transition),
            in_off: b.in_off,
            out_off: b.out_off,
            width_sites: widths[i],
        }
    };
    match only {
        Some(ix) => ix.iter().map(|&i| make(i)).collect(),
        None => (0..bufs.len()).map(make).collect(),
    }
}

/// The width of `cell` in whole placement sites; `None` when the cell has no site, a site of no
/// width, or a width that is not a whole number of site widths (no rounding, and a database unit
/// is never a site).
#[must_use]
pub fn sites_of(libs: &LibSet, cell: LibCellId) -> Option<u32> {
    width_in_sites(libs.master(cell), libs.sites())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn timing() -> BufferTiming {
        BufferTiming {
            in_pin: 0,
            out_pin: 1,
            in_cap_ff: 1.0,
            in_fanout_load: None,
        }
    }

    fn cand(id: u32, name: &str, area: Option<f64>, t: Option<BufferTiming>) -> Cand {
        Cand {
            cell: LibCellId::new(id),
            name: name.to_owned(),
            area,
            timing: t,
            offs: Default::default(),
        }
    }

    #[test]
    fn a_buffer_without_timing_or_area_is_left_out_with_a_note() {
        let (bufs, notes) = usable(vec![
            cand(0, "ok", Some(2.0), Some(timing())),
            cand(1, "no_arc", Some(2.0), None),
            cand(2, "no_area", None, Some(timing())),
            cand(3, "ok2", Some(3.0), Some(timing())),
        ]);
        let names: Vec<_> = bufs.iter().map(|b| b.name.as_str()).collect();
        assert_eq!(names, ["ok", "ok2"]);
        let codes: Vec<_> = notes.iter().map(|n| n.code().as_str()).collect();
        assert_eq!(codes, ["OPT0029", "OPT0030"]);
        assert!(
            notes[0].message.contains("`no_arc`"),
            "{}",
            notes[0].message
        );
        assert!(
            notes[1].message.contains("`no_area`"),
            "{}",
            notes[1].message
        );
    }
}
