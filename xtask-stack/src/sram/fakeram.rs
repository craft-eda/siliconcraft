//! Views with the rules of `FakeRAM2.0`, the profile `asap7-fakeram2-v1`.
//!
//! The size and the pin layout are `utils/area.py` and `utils/create_lef.py` of `FakeRAM2.0`
//! (BSD-3-Clause), with the values of its configuration file in the profile: a bit cell of two
//! contacted poly pitches by ten fin pitches, 20 percent more on each side, the size snapped up,
//! every pin on the left edge of the pin layer in the groups read data, write data, address and
//! controls, the supply as straps of that layer, an obstruction over the macro on every layer up
//! to it. A write mask lane group follows the write data and extra inputs follow the controls:
//! `FakeRAM2.0` has neither, the black boxes of the corpus do. The arithmetic is in integer
//! nanometres, so the same input gives the same bytes.

use std::fmt::Write as _;

use anyhow::{Result, bail};

use super::profile::Fakeram;
use super::views::{MacroSpec, Names, ceil_div, mask_lanes, um};

/// The default names of the views, the pins of `FakeRAM2.0`; `pin_names` replaces them.
pub(super) fn names(spec: &MacroSpec) -> Names {
    let p = spec.pin_names.as_ref();
    let named = |f: fn(&super::views::PinNames) -> &String, default: &str| {
        p.map_or_else(|| default.to_owned(), |n| f(n).clone())
    };
    let optional =
        |v: Option<&String>, default: &str| v.map_or_else(|| default.to_owned(), Clone::clone);
    Names {
        clk: named(|n| &n.clk, "clk"),
        select: named(|n| &n.select, "ce_in"),
        write_enable: named(|n| &n.write_enable, "we_in"),
        addr: named(|n| &n.addr, "addr_in"),
        din: named(|n| &n.din, "wd_in"),
        dout: named(|n| &n.dout, "rd_out"),
        wmask: optional(p.and_then(|n| n.wmask.as_ref()), "w_mask_in"),
        extra_inputs: p.map_or_else(Vec::new, |n| n.extra_inputs.clone()),
        power: optional(p.and_then(|n| n.power.as_ref()), "VDD"),
        ground: optional(p.and_then(|n| n.ground.as_ref()), "VSS"),
    }
}

/// The array height and width before the snap, in tenths of a nanometre: `depth / mux` rows of
/// ten fin pitches and `bits * mux` columns of two poly pitches, each times 1.2.
fn raw_size(spec: &MacroSpec, mux: u32, r: &Fakeram) -> (i64, i64) {
    let rows = i64::from(spec.words / mux);
    let cols = i64::from(spec.bits) * i64::from(mux);
    (
        10 * r.fin_pitch_nm * rows * 12,
        2 * r.contacted_poly_pitch_nm * cols * 12,
    )
}

/// The size in nanometres, snapped up, as width and height.
pub(super) fn size(spec: &MacroSpec, mux: u32, r: &Fakeram, snap_height_nm: i64) -> (i64, i64) {
    let (h, w) = raw_size(spec, mux, r);
    (
        ceil_div(w, r.snap_width_nm * 10) * r.snap_width_nm,
        ceil_div(h, snap_height_nm * 10) * snap_height_nm,
    )
}

/// The Liberty area in square microns: the array before the snap, as `FakeRAM2.0` gives it.
#[allow(
    clippy::cast_precision_loss,
    reason = "a macro is far below 2^52 units"
)]
pub(super) fn raw_area_um2(spec: &MacroSpec, mux: u32, r: &Fakeram) -> f64 {
    let (h, w) = raw_size(spec, mux, r);
    (h as f64) * (w as f64) / 1e8
}

/// The signal pins on the left edge, in order: `(name, output)`, with the groups apart.
fn pin_groups(spec: &MacroSpec, n: &Names) -> Vec<Vec<(String, bool)>> {
    let bus = |base: &str, width: u32, out: bool| -> Vec<(String, bool)> {
        (0..width).map(|i| (format!("{base}[{i}]"), out)).collect()
    };
    let mut groups = vec![bus(&n.dout, spec.bits, true), bus(&n.din, spec.bits, false)];
    let lanes = mask_lanes(spec);
    if lanes > 0 {
        groups.push(bus(&n.wmask, lanes, false));
    }
    groups.push(bus(&n.addr, spec.words.ilog2(), false));
    let mut controls = vec![
        (n.write_enable.clone(), false),
        (n.select.clone(), false),
        (n.clk.clone(), false),
    ];
    controls.extend(n.extra_inputs.iter().map(|e| (e.clone(), false)));
    groups.push(controls);
    groups
}

/// The LEF of the macro and its number of signal pins.
///
/// # Errors
/// The pins do not fit on the left edge.
#[allow(
    clippy::many_single_char_names,
    reason = "r, w, h, s and y are the rules, the size, the text and the pin position"
)]
pub(super) fn lef_text(
    spec: &MacroSpec,
    r: &Fakeram,
    w: i64,
    h: i64,
    prop: &str,
    header: &str,
) -> Result<(String, usize)> {
    let names = names(spec);
    let groups = pin_groups(spec, &names);
    let pins: i64 = groups
        .iter()
        .map(|g| i64::try_from(g.len()).unwrap_or(i64::MAX))
        .sum();
    let pitch = r.pin_pitch_nm;
    let tracks = (h - 2 * pitch) / pitch;
    if tracks < pins {
        bail!(
            "{}: {pins} pins on the left edge of {} microns have {tracks} tracks",
            spec.name,
            um(h)
        );
    }
    // The pins take the largest whole number of tracks each, the tracks left over go between the
    // groups.
    let per_pin = tracks / pins;
    let spaces = i64::try_from(groups.len()).unwrap_or(1) - 1;
    let group_gap = (tracks - pins * per_pin) / spaces * pitch;
    let mut s = String::new();
    for line in header.lines() {
        let _ = writeln!(s, "# {line}");
    }
    s.push_str("VERSION 5.8 ;\nBUSBITCHARS \"[]\" ;\nDIVIDERCHAR \"/\" ;\n");
    s.push_str("PROPERTYDEFINITIONS\n  MACRO sc_abstract STRING ;\nEND PROPERTYDEFINITIONS\n");
    let _ = writeln!(s, "MACRO {}", spec.name);
    s.push_str("  CLASS BLOCK ;\n  ORIGIN 0 0 ;\n");
    let _ = writeln!(s, "  SIZE {} BY {} ;", um(w), um(h));
    s.push_str("  SYMMETRY X Y R90 ;\n");
    let _ = writeln!(s, "  PROPERTY sc_abstract \"{prop}\" ;");
    let layer = &r.metal_layer;
    let half = r.pin_width_nm / 2;
    let mut y = pitch + half;
    for (k, group) in groups.iter().enumerate() {
        if k > 0 {
            y += group_gap;
        }
        for (name, output) in group {
            let _ = writeln!(s, "  PIN {name}");
            let dir = if *output { "OUTPUT" } else { "INPUT" };
            let _ = writeln!(s, "    DIRECTION {dir} ;");
            s.push_str("    USE SIGNAL ;\n    SHAPE ABUTMENT ;\n    PORT\n");
            let _ = writeln!(s, "      LAYER {layer} ;");
            let _ = writeln!(
                s,
                "        RECT 0 {} {} {} ;",
                um(y - half),
                um(r.pin_width_nm),
                um(y + half)
            );
            s.push_str("    END\n");
            let _ = writeln!(s, "  END {name}");
            y += pitch * per_pin;
        }
    }
    // Straps of alternating supplies, four pin widths wide, eight pin pitches apart.
    let strap_half = r.pin_width_nm * 2;
    let straps = pitch * 8;
    for (name, usage, first) in [
        (&names.ground, "GROUND", pitch),
        (&names.power, "POWER", pitch + straps),
    ] {
        let _ = writeln!(s, "  PIN {name}");
        let _ = writeln!(s, "    DIRECTION INOUT ;\n    USE {usage} ;\n    PORT");
        let _ = writeln!(s, "      LAYER {layer} ;");
        let mut at = first;
        while at <= h - pitch {
            let _ = writeln!(
                s,
                "        RECT {} {} {} {} ;",
                um(pitch),
                um(at - strap_half),
                um(w - pitch),
                um(at + strap_half)
            );
            at += straps * 2;
        }
        s.push_str("    END\n");
        let _ = writeln!(s, "  END {name}");
    }
    s.push_str("  OBS\n");
    for l in &r.obstruction_layers {
        let _ = writeln!(s, "    LAYER {l} ;\n      RECT 0 0 {} {} ;", um(w), um(h));
    }
    s.push_str("  END\n");
    let _ = writeln!(s, "END {}", spec.name);
    s.push_str("END LIBRARY\n");
    Ok((s, usize::try_from(pins).unwrap_or(0)))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::super::profile::Profile;
    use super::super::views::{PinNames, Ports, Tech, generate};
    use super::*;

    /// The LEF of `fakeram_256x128` of the reference platform, as published.
    const PUBLISHED_LEF: &[u8] = include_bytes!("../../data/sram/fakeram2/fakeram_256x128.lef");

    fn zero_tech() -> Tech {
        Tech {
            site_w: 0,
            row_h: 0,
            vertical: (0, 0),
            horizontal: (0, 0),
        }
    }

    fn profile() -> Profile {
        Profile::named("asap7-fakeram2-v1").unwrap()
    }

    fn spec(name: &str, words: u32, bits: u32, mux: u32, write_mask: u32) -> MacroSpec {
        MacroSpec {
            name: name.to_owned(),
            words,
            bits,
            mux: Some(mux),
            ports: Ports::OneRw,
            write_mask,
            pin_names: None,
        }
    }

    /// The shapes of each pin, by pin name: layer and rectangle in database units.
    type PinShapes = BTreeMap<String, Vec<(String, [i64; 4])>>;

    /// `(pin, layer, rects)` of a LEF macro, in database units, in pin name order.
    fn shapes(text: &[u8]) -> (PinShapes, (f64, f64)) {
        let (lef, _) = sc_io::lef::read(text, "t.lef").unwrap();
        let m = &lef.macros[0];
        let mut out = BTreeMap::new();
        #[allow(clippy::cast_possible_truncation, reason = "microns in a macro")]
        let dbu = |v: f64| (v * 1000.0).round() as i64;
        for p in &m.pins {
            let rects = p
                .shapes
                .iter()
                .map(|g| {
                    (
                        g.layer.clone(),
                        [
                            dbu(g.rect[0]),
                            dbu(g.rect[1]),
                            dbu(g.rect[2]),
                            dbu(g.rect[3]),
                        ],
                    )
                })
                .collect();
            out.insert(p.name.clone(), rects);
        }
        (out, m.size.expect("a size"))
    }

    #[test]
    #[allow(clippy::many_single_char_names, reason = "p, r, s, w and h")]
    fn the_rules_give_every_published_size() {
        let p = profile();
        let r = p.fakeram.as_ref().unwrap();
        assert!(p.published.len() >= 10);
        for row in &p.published {
            let s = spec(&row.name, row.words, row.bits, row.banks, 0);
            let (w, h) = size(&s, row.banks, r, row.snap_height_nm);
            assert_eq!(
                (um(w), um(h)),
                (
                    super::super::views::dec(row.width_um, 3),
                    super::super::views::dec(row.height_um, 3)
                ),
                "{}",
                row.name
            );
        }
    }

    #[test]
    fn the_view_of_256x128_has_the_published_shapes() {
        let p = profile();
        let v = generate(
            &spec("fakeram_256x128", 256, 128, 1, 0),
            &p,
            &zero_tech(),
            false,
        )
        .unwrap();
        let (ours, size_ours) = shapes(v.lef.as_bytes());
        let (theirs, size_theirs) = shapes(PUBLISHED_LEF);
        assert_eq!(size_ours, size_theirs);
        assert_eq!(size_ours, (16.72, 84.0));
        assert_eq!(ours.len(), theirs.len());
        for (name, rects) in &theirs {
            assert_eq!(ours.get(name), Some(rects), "pin {name}");
        }
        // The Liberty area before the snap and the numbers of the published file.
        assert!(v.lib.contains("area : 1375.941 ;"), "{}", &v.lib[..600]);
        assert!(v.lib.contains("cell_leakage_power : 0.1289 ;"));
        assert!(v.lib.contains("timing_type : rising_edge ;"));
        // The numbers of the published file, in the units of the kit.
        assert!(v.lib.contains("time_unit : \"1ps\" ;"));
        assert!(v.lib.contains("capacitive_load_unit (1, ff) ;"));
        assert!(v.lib.contains("values (\"218, 218, 218\") ;"));
        assert!(v.lib.contains("values (\"9, 118, 227\") ;"));
        assert!(v.lib.contains("index_1 (\"5, 252.5, 500\") ;"));
        assert!(v.lib.contains("capacitance : 25 ;"));
        assert!(v.lib.contains("voltage_map (VDD, 0.7) ;"));
        assert!(v.lib.contains("nom_voltage : 0.7 ;"), "{}", &v.lib[..900]);
        assert!(v.lib.contains("pg_pin (VDD)"));
    }

    #[test]
    fn write_mask_and_extra_inputs_keep_the_rules() {
        let p = profile();
        let mut s = spec("m", 256, 45, 2, 8);
        s.pin_names = Some(PinNames {
            clk: "clk_i".to_owned(),
            select: "req_i".to_owned(),
            write_enable: "we_i".to_owned(),
            addr: "addr_i".to_owned(),
            din: "wdata_i".to_owned(),
            dout: "rdata_o".to_owned(),
            wmask: Some("be_i".to_owned()),
            extra_inputs: vec!["rst_ni".to_owned()],
            power: Some("VDD".to_owned()),
            ground: Some("VSS".to_owned()),
        });
        let v = generate(&s, &p, &zero_tech(), false).unwrap();
        let (pins, size) = shapes(v.lef.as_bytes());
        // 2 x 45 + 6 lanes + 8 address + 4 controls and two supplies.
        assert_eq!(pins.len(), 110);
        assert_eq!(size, (11.78, 42.0));
        assert!(pins.contains_key("be_i[5]") && pins.contains_key("rst_ni"));
        // Every signal pin is on the left edge, on the pin layer, on a track of the layer.
        for (name, rects) in pins
            .iter()
            .filter(|(n, _)| !matches!(n.as_str(), "VDD" | "VSS"))
        {
            let [(layer, r)] = rects.as_slice() else {
                panic!("{name}");
            };
            assert_eq!((layer.as_str(), r[0], r[2]), ("M4", 0, 24), "{name}");
            assert_eq!(r[1] % 48, 0, "{name}");
        }
        // Two runs give the same bytes.
        let again = generate(&s, &p, &zero_tech(), false).unwrap();
        assert_eq!((v.lef, v.lib), (again.lef, again.lib));
    }

    #[test]
    fn pins_that_do_not_fit_are_refused_with_the_numbers() {
        let p = profile();
        let e = generate(&spec("m", 64, 4096, 1, 0), &p, &zero_tech(), true)
            .err()
            .unwrap()
            .to_string();
        assert!(
            e.contains("m: 8201 pins on the left edge of 21 microns"),
            "{e}"
        );
    }
}
