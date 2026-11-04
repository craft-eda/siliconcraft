//! The buffers `opt.buffer` may insert.

use sc_api::diag::Diagnostic;
use sc_core::id::LibCellId;
use sc_db::LibSet;
use sc_db::library::Master;
use sc_synth::DontUse;

use crate::edit::buffer_pins;

use crate::codes::{NO_BUFFER, NOT_A_BUFFER, NOT_A_CELL};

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
