//! The writer of the pin rule file: the stored record, with the pads and the pins as they are, as
//! the TOML text that `floorplan.pin_rules` reads.
//!
//! The pads are written as pads at absolute positions (`io_pad`, `io_supply` with `at_um`), which
//! carry both order and position; the groups of pad ports and the `after` places of the stored
//! rules are replaced by them. The port rules (groups, regions, mirrors, exclusions, layer rules)
//! are written as stored. A pin of a port that no stored region holds gets a region of one DBU
//! at its position, and a layer rule when the port has none, so that the pin placer finds it
//! again on the same slot. Tables and keys are in the order of the format page; floats are
//! written exactly (the shortest text that reads back as the same number).

use std::fmt::Write as _;

use crate::io::SupplyRole;
use crate::record::PinRecord;
use crate::slots::Edge;

/// A pad port at an absolute position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PadRow {
    /// The port.
    pub port: String,
    /// The guide.
    pub guide: String,
    /// The position along the guide in DBU.
    pub at: i64,
}

/// A supply pad at an absolute position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupplyRow {
    /// The instance name.
    pub name: String,
    /// The role.
    pub role: SupplyRole,
    /// The guide.
    pub guide: String,
    /// The position along the guide in DBU.
    pub at: i64,
}

/// A pin on the boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinRow {
    /// The port.
    pub port: String,
    /// The edge.
    pub edge: Edge,
    /// The position along the edge in DBU from the lower-left corner of the boundary.
    pub at: i64,
    /// The layer name.
    pub layer: Option<String>,
}

fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn list(v: &[String]) -> String {
    format!(
        "[{}]",
        v.iter().map(|s| quote(s)).collect::<Vec<_>>().join(", ")
    )
}

/// A length in microns as TOML: the shortest decimal text that reads back as the number, with a
/// point (an integer is `100.0`).
#[must_use]
pub fn microns(v: i64, units: i64) -> String {
    #[allow(
        clippy::cast_precision_loss,
        reason = "positions are far below 2^53 DBU"
    )]
    let x = v as f64 / units as f64;
    let text = format!("{x}");
    if text.contains('.') || text.contains('e') {
        text
    } else {
        format!("{text}.0")
    }
}

fn edge_text(e: Edge) -> &'static str {
    match e {
        Edge::Bottom => "bottom",
        Edge::Right => "right",
        Edge::Top => "top",
        Edge::Left => "left",
    }
}

/// Writes the rule file text.
///
/// `units` is the database units per micron.
#[must_use]
#[allow(
    clippy::too_many_lines,
    reason = "one block for each table, in the order of the page"
)]
pub fn write(
    rec: &PinRecord,
    units: i64,
    pads: &[PadRow],
    supplies: &[SupplyRow],
    pins: &[PinRow],
) -> String {
    let mut s = String::new();
    let um = |v: i64| microns(v, units);
    if let Some(g) = &rec.geometry {
        s.push_str("[geometry]\n");
        let _ = writeln!(s, "io_layers_horizontal = {}", list(&g.horizontal));
        let _ = writeln!(s, "io_layers_vertical = {}", list(&g.vertical));
        if let Some(b) = g.boundary {
            let _ = writeln!(s, "io_edge = {}", quote(b.name()));
        }
        if let Some(n) = g.min_spacing_tracks {
            let _ = writeln!(s, "io_min_spacing_tracks = {n}");
        }
        if let Some(k) = g.corner_keepout_um {
            let t = format!("{k}");
            let _ = writeln!(
                s,
                "io_corner_keepout_um = {}",
                if t.contains('.') { t } else { format!("{t}.0") }
            );
        }
        s.push('\n');
    }
    for g in &rec.rules.groups {
        let _ = writeln!(
            s,
            "[[group]]\nname = {}\nports = {}\nordered = {}\n",
            quote(&g.name),
            list(&g.ports),
            g.ordered
        );
    }
    let held: std::collections::BTreeSet<&str> = rec
        .rules
        .regions
        .iter()
        .flat_map(|r| r.ports.iter().map(String::as_str))
        .collect();
    for r in &rec.rules.regions {
        let _ = writeln!(
            s,
            "[[region]]\nports = {}\nedge = {}\nfrom_um = {}\nto_um = {}\n",
            list(&r.ports),
            quote(edge_text(r.interval.edge)),
            um(r.interval.from),
            um(r.interval.to)
        );
    }
    let layered: std::collections::BTreeSet<&str> = rec
        .rules
        .layers
        .iter()
        .flat_map(|r| r.ports.iter().map(String::as_str))
        .collect();
    for p in pins {
        if held.contains(p.port.as_str()) {
            continue;
        }
        let (from, to) = (p.at, p.at + 1);
        let _ = writeln!(
            s,
            "[[region]]\nports = [{}]\nedge = {}\nfrom_um = {}\nto_um = {}\n",
            quote(&p.port),
            quote(edge_text(p.edge)),
            um(from),
            um(to)
        );
    }
    for m in &rec.rules.mirrors {
        let _ = writeln!(
            s,
            "[[mirror]]\nports = {}\n",
            list(&[m.a.clone(), m.b.clone()])
        );
    }
    for e in &rec.rules.excluded {
        let _ = writeln!(
            s,
            "[[exclude]]\nedge = {}\nfrom_um = {}\nto_um = {}\n",
            quote(edge_text(e.edge)),
            um(e.from),
            um(e.to)
        );
    }
    for l in &rec.rules.layers {
        let _ = writeln!(
            s,
            "[[layer]]\nports = {}\nlayers = {}\n",
            list(&l.ports),
            list(&l.layers)
        );
    }
    for p in pins {
        if layered.contains(p.port.as_str()) {
            continue;
        }
        if let Some(l) = &p.layer {
            let _ = writeln!(
                s,
                "[[layer]]\nports = [{}]\nlayers = [{}]\n",
                quote(&p.port),
                quote(l)
            );
        }
    }
    if let Some(io) = &rec.io {
        s.push_str("[io]\n");
        let _ = writeln!(s, "offset_um = {}", um(io.offset));
        if let Some(g) = io.slot {
            let _ = writeln!(s, "slot_um = {}", um(g));
        }
        s.push('\n');
        let c = &io.cells;
        if c.corner.is_some()
            || !c.fillers.is_empty()
            || c.bond_pad.is_some()
            || c.bond_side.is_some()
            || c.supply.iter().any(Option::is_some)
        {
            s.push_str("[io_cells]\n");
            if let Some(n) = &c.corner {
                let _ = writeln!(s, "corner = {}", quote(n));
            }
            if !c.fillers.is_empty() {
                let _ = writeln!(s, "fillers = {}", list(&c.fillers));
            }
            if let Some(n) = &c.bond_pad {
                let _ = writeln!(s, "bond_pad = {}", quote(n));
            }
            if let Some(n) = &c.bond_side {
                let _ = writeln!(s, "bond_side = {}", quote(n));
            }
            for (r, n) in SupplyRole::ALL.iter().zip(&c.supply) {
                if let Some(n) = n {
                    let _ = writeln!(s, "{} = {}", r.key(), quote(n));
                }
            }
            s.push('\n');
        }
        for p in &io.pad_cells {
            s.push_str("[[io_pad_cell]]\n");
            let _ = writeln!(s, "cell = {}", quote(&p.cell));
            let _ = writeln!(s, "pad_pin = {}", quote(&p.pad_pin));
            if !p.power_pins.is_empty() {
                let _ = writeln!(s, "power_pins = {}", list(&p.power_pins));
            }
            if !p.ground_pins.is_empty() {
                let _ = writeln!(s, "ground_pins = {}", list(&p.ground_pins));
            }
            s.push('\n');
        }
        if io.supply_nets.iter().any(Option::is_some) {
            s.push_str("[io_supply_nets]\n");
            for (r, n) in SupplyRole::ALL.iter().zip(&io.supply_nets) {
                if let Some(n) = n {
                    let _ = writeln!(s, "{} = {}", r.key(), quote(n));
                }
            }
            s.push('\n');
        }
        if !io.ring_nets.is_empty() {
            s.push_str("[io_ring_nets]\n");
            for r in &io.ring_nets {
                let _ = writeln!(s, "{} = {}", quote(&r.pin), quote(&r.net));
            }
            s.push('\n');
        }
        for p in pads {
            let _ = writeln!(
                s,
                "[[io_pad]]\nport = {}\nguide = {}\nat_um = {}\n",
                quote(&p.port),
                quote(&p.guide),
                um(p.at)
            );
        }
        for p in supplies {
            let _ = writeln!(
                s,
                "[[io_supply]]\nname = {}\nrole = {}\nguide = {}\nat_um = {}\n",
                quote(&p.name),
                quote(p.role.key()),
                quote(&p.guide),
                um(p.at)
            );
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn microns_are_exact_and_have_a_point() {
        assert_eq!(microns(100_000, 1000), "100.0");
        assert_eq!(microns(239_665, 1000), "239.665");
        assert_eq!(microns(0, 1000), "0.0");
        assert_eq!(microns(1, 2000), "0.0005");
    }

    #[test]
    fn the_pad_cells_are_written_and_read_back() {
        let rec = crate::record::tests::sample();
        let text = write(&rec, 1000, &[], &[], &[]);
        assert!(
            text.contains(
                "[[io_pad_cell]]\ncell = \"analog\"\npad_pin = \"P_PAD\"\npower_pins = [\"VDDA\"]\nground_pins = [\"VSSA\", \"VSSD\"]\n"
            ),
            "{text}"
        );
        let file = crate::file::parse(&text, "w.toml").unwrap();
        assert_eq!(file.io_pad_cells.len(), 1);
        assert_eq!(file.io_pad_cells[0].cell, "analog");
        assert_eq!(file.io_pad_cells[0].ground_pins, ["VSSA", "VSSD"]);
    }

    #[test]
    fn strings_are_escaped() {
        assert_eq!(quote("a\"b\\c"), "\"a\\\"b\\\\c\"");
        assert_eq!(
            list(&["x[0]".to_owned(), "y".to_owned()]),
            "[\"x[0]\", \"y\"]"
        );
    }
}
