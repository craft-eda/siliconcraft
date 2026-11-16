//! The gate of the I/O ring: the pad test `skywater130_coyote_tc` of the pinned `OpenROAD`
//! (`src/pad/test/`, needs `SC_OPENROAD_PAD_TEST`), rebuilt with our steps from the same LEF
//! files, against its golden DEF (`defok`) read as it is.
//!
//! The design is the netlist of the test (154 signal pads), the LEF files of its I/O cells and
//! its Liberty file, the die of its `initialize_floorplan`. The rule file is made from the golden
//! pad positions; our steps (`floorplan.pin_rules`, `floorplan.place_pads`, `floorplan.finish_io`
//! with `connect = false`, see the design page) make the supply pads, corners, fillers and
//! terminals. Every pad, corner, filler and terminal is compared by position and orientation; the
//! differences, with their reasons, are in `KNOWN`.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use sc_core::names::NameLookup as _;
use serde_json::json;

use crate::timing_driven::{new_ctx, run, standard};

/// A component of the golden DEF.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Comp {
    master: String,
    at: (i64, i64),
    orient: String,
}

/// A rectangle `(x0, y0, x1, y1)` in DBU.
type Rect4 = (i64, i64, i64, i64);

/// A pin of the golden DEF that has a shape: layer, shape relative to the location, location.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Pin {
    layer: String,
    rect: Rect4,
    at: (i64, i64),
    orient: String,
}

/// The names in the DEF escape `[` and `]`; the design does not.
fn plain(name: &str) -> String {
    name.replace('\\', "")
}

fn numbers(s: &str) -> Vec<i64> {
    s.split(|c: char| !(c.is_ascii_digit() || c == '-'))
        .filter(|t| !t.is_empty() && *t != "-")
        .map(|t| t.parse().unwrap())
        .collect()
}

/// The `COMPONENTS` of the DEF with a `FIXED` placement.
fn golden_components(text: &str) -> BTreeMap<String, Comp> {
    let mut out = BTreeMap::new();
    let mut inside = false;
    for line in text.lines() {
        if line.starts_with("COMPONENTS") {
            inside = true;
            continue;
        }
        if line.starts_with("END COMPONENTS") {
            break;
        }
        if !inside {
            continue;
        }
        let t: Vec<&str> = line.split_whitespace().collect();
        let Some(f) = t.iter().position(|w| *w == "FIXED") else {
            continue;
        };
        let nums = numbers(&t[f + 1..f + 5].join(" "));
        out.insert(
            plain(t[1]),
            Comp {
                master: t[2].to_owned(),
                at: (nums[0], nums[1]),
                orient: t[f + 5].to_owned(),
            },
        );
    }
    out
}

/// The pins of the DEF that have a `LAYER` shape and a `FIXED` location.
fn golden_pins(text: &str) -> BTreeMap<String, Pin> {
    let mut out = BTreeMap::new();
    let (mut name, mut layer, mut rect): (String, Option<String>, Option<Rect4>) =
        (String::new(), None, None);
    let mut inside = false;
    for line in text.lines() {
        if line.starts_with("PINS") {
            inside = true;
            continue;
        }
        if line.starts_with("END PINS") {
            break;
        }
        if !inside {
            continue;
        }
        let t: Vec<&str> = line.split_whitespace().collect();
        if t.first() == Some(&"-") {
            name = plain(t[1]);
            layer = None;
            rect = None;
        }
        if let Some(l) = t.iter().position(|w| *w == "LAYER") {
            layer = Some(t[l + 1].to_owned());
            let n = numbers(&t[l + 2..].join(" "));
            rect = Some((n[0], n[1], n[2], n[3]));
        }
        if let Some(f) = t.iter().position(|w| *w == "FIXED")
            && let (Some(l), Some(r)) = (layer.clone(), rect)
        {
            let n = numbers(&t[f + 1..f + 5].join(" "));
            out.insert(
                name.clone(),
                Pin {
                    layer: l,
                    rect: r,
                    at: (n[0], n[1]),
                    orient: t[f + 5].to_owned(),
                },
            );
        }
    }
    out
}

/// The differences between the reference and our steps that are known, with their reasons.
/// Each is compared by its text.
const KNOWN: &[&str] = &[];

fn lefs(data: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(data.join("lef"))
        .unwrap()
        .map(|e| e.unwrap().path().display().to_string())
        .collect();
    v.sort();
    v
}

fn data() -> PathBuf {
    sc_io::testdata::openroad_pad_test()
}

#[test]
#[allow(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "one design, one rule file, the comparisons"
)]
fn the_coyote_ring_matches_the_reference() {
    let data = data();
    let golden = std::fs::read_to_string(data.join("coyote_tc.defok")).unwrap();
    let comps = golden_components(&golden);
    let pins = golden_pins(&golden);
    let (die_w, die_h) = (5_400_000_i64, 4_616_330_i64);

    // The design: the netlist, the I/O cells, the die of the test.
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("io.sclib").display().to_string();
    let mut ctx = new_ctx();
    run(
        &reg,
        "lib.build",
        &mut ctx,
        json!({
            "liberty": data.join("lib/sky130_dummy_io.lib"),
            "tech_lef": data.join("sky130hs.tlef"),
            "cell_lefs": lefs(&data),
            "out": out,
        }),
    )
    .unwrap();
    run(
        &reg,
        "lib.load",
        &mut ctx,
        json!({"corner": "tt", "sclib": [out]}),
    )
    .unwrap();
    run(
        &reg,
        "io.read_verilog",
        &mut ctx,
        json!({"files": [data.join("coyote_tc.v")]}),
    )
    .unwrap();
    let mut tx = ctx.db.begin();
    tx.set_die(Some(sc_core::geom::Rect {
        lo: sc_core::geom::Point { x: 0, y: 0 },
        hi: sc_core::geom::Point {
            x: i32::try_from(die_w).unwrap(),
            y: i32::try_from(die_h).unwrap(),
        },
    }))
    .unwrap();
    let _ = tx.commit("die");

    // The rule file from the golden positions of the pads.
    let (pad_port, size_of) = {
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        let libs = d.libs.as_deref().unwrap();
        let ports = sc_floorplan::pads::pad_ports(d, libs, d.top.unwrap()).unwrap();
        let by_inst: BTreeMap<String, String> = ports
            .iter()
            .map(|p| {
                (
                    d.name(*d.insts.name.get(p.inst.raw())).to_owned(),
                    p.name.clone(),
                )
            })
            .collect();
        let size_of: BTreeMap<String, (i64, i64)> = comps
            .values()
            .map(|c| {
                let m = libs.master(libs.cell(&c.master).unwrap());
                (c.master.clone(), (i64::from(m.size.x), i64::from(m.size.y)))
            })
            .collect();
        (by_inst, size_of)
    };
    let um = |v: i64| sc_pins::write::microns(v, 1000);
    let guide_and_pos = |c: &Comp| -> (&'static str, i64) {
        let along = size_of[&c.master].0;
        match c.orient.as_str() {
            "S" => ("bottom", c.at.0),
            "E" => ("right", c.at.1),
            "FN" => ("top", die_w - (c.at.0 + along)),
            "FE" => ("left", die_h - (c.at.1 + along)),
            o => panic!("orientation {o}"),
        }
    };
    let mut rules = String::from(
        "[io]\noffset_um = 0.0\n\n[io_cells]\ncorner = \"sky130_fd_io__corner_bus_overlay\"\nfillers = [\"s8iom0s8_com_bus_slice_1um\"]\nbond_side = \"north\"\nio_power = \"sky130_fd_io__top_power_hvc_wpad\"\nio_ground = \"sky130_fd_io__top_ground_hvc_wpad\"\n\n[io_supply_nets]\nio_power = \"VDDIO\"\nio_ground = \"VSSIO\"\n\n",
    );
    for (name, c) in &comps {
        if name.starts_with("IO_") {
            continue;
        }
        let (guide, pos) = guide_and_pos(c);
        if let Some(port) = pad_port.get(name) {
            let _ = write!(
                rules,
                "[[io_pad]]\nport = \"{port}\"\nguide = \"{guide}\"\nat_um = {}\n\n",
                um(pos)
            );
        } else {
            let role = if c.master.contains("power") {
                "io_power"
            } else {
                "io_ground"
            };
            let _ = write!(
                rules,
                "[[io_supply]]\nname = \"{name}\"\nrole = \"{role}\"\nguide = \"{guide}\"\nat_um = {}\n\n",
                um(pos)
            );
        }
    }
    let file = dir.path().join("coyote.toml");
    std::fs::write(&file, &rules).unwrap();
    run(&reg, "floorplan.pin_rules", &mut ctx, json!({"file": file})).unwrap();
    run(
        &reg,
        "floorplan.place_pads",
        &mut ctx,
        json!({"require": "clean"}),
    )
    .unwrap();
    let done = run(
        &reg,
        "floorplan.finish_io",
        &mut ctx,
        json!({"fill": true, "corners": true, "bond_pads": false, "connect": false}),
    )
    .unwrap();

    // Compare.
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let mut ours: BTreeMap<String, Comp> = BTreeMap::new();
    for i in 0..d.insts.len() {
        if !*d.insts.alive.get(i) {
            continue;
        }
        let sc_db::MasterRef::LibCell(c) = *d.insts.master.get(i) else {
            continue;
        };
        ours.insert(
            d.name(*d.insts.name.get(i)).to_owned(),
            Comp {
                master: d.libs.as_deref().unwrap().master(c).name.clone(),
                at: (i64::from(*d.insts.x.get(i)), i64::from(*d.insts.y.get(i))),
                orient: format!("{:?}", d.insts.orient.get(i)),
            },
        );
    }
    let mut diffs: Vec<String> = Vec::new();
    // Pads: by name.
    let mut pads = 0;
    for (name, g) in comps.iter().filter(|(n, _)| !n.starts_with("IO_")) {
        pads += 1;
        match ours.get(name) {
            Some(o) if o == g => {}
            Some(o) => diffs.push(format!("pad {name}: reference {g:?}, ours {o:?}")),
            None => diffs.push(format!("pad {name}: missing")),
        }
    }
    // Corners and fillers: by position (the names are the tool's own).
    let key = |c: &Comp| (c.master.clone(), c.at, c.orient.clone());
    for (kind, g_prefix, o_prefix) in [
        ("corner", "IO_CORNER_", "io_corner_"),
        ("filler", "IO_FILL_", "io_fill_"),
    ] {
        let mut want: Vec<_> = comps
            .iter()
            .filter(|(n, _)| n.starts_with(g_prefix))
            .map(|(_, c)| key(c))
            .collect();
        let mut got: Vec<_> = ours
            .iter()
            .filter(|(n, _)| n.starts_with(o_prefix))
            .map(|(_, c)| key(c))
            .collect();
        want.sort();
        got.sort();
        if want != got {
            let missing: Vec<_> = want.iter().filter(|w| !got.contains(w)).take(3).collect();
            let extra: Vec<_> = got.iter().filter(|w| !want.contains(w)).take(3).collect();
            diffs.push(format!(
                "{kind}s: reference {}, ours {}; first only in the reference {missing:?}, first only ours {extra:?}",
                want.len(),
                got.len()
            ));
        }
    }
    // Terminals: by port.
    let layer_name = |l: Option<sc_core::id::LayerId>| {
        l.map(|l| d.libs.as_deref().unwrap().layers()[l.index()].name.clone())
    };
    let mut terminals = 0;
    for (port, g) in &pins {
        let pid = d
            .module_ports(d.top.unwrap())
            .into_iter()
            .find(|&p| plain(&d.port_names(p).0) == *port)
            .unwrap_or_else(|| panic!("no port {port}"));
        let ids = d.io_pins_of(sc_core::id::PortId::new(pid));
        let [pin] = ids[..] else {
            diffs.push(format!("terminal {port}: {} pins", ids.len()));
            continue;
        };
        terminals += 1;
        let i = pin.raw();
        let s = *d.io_pins.shape.get(i);
        let o = Pin {
            layer: layer_name(d.io_pins.layer_of(pin)).unwrap_or_default(),
            rect: (
                i64::from(s.lo.x),
                i64::from(s.lo.y),
                i64::from(s.hi.x),
                i64::from(s.hi.y),
            ),
            at: (
                i64::from(d.io_pins.at.get(i).x),
                i64::from(d.io_pins.at.get(i).y),
            ),
            orient: format!("{:?}", d.io_pins.orient.get(i)),
        };
        if &o != g {
            diffs.push(format!("terminal {port}: reference {g:?}, ours {o:?}"));
        }
    }
    // Every pad port has a terminal, and only those.
    assert_eq!(done["terminals"], 154);
    assert_eq!(terminals, 154, "a terminal for each pad port");
    assert_eq!(pads, 214, "154 signal pads and 60 supply pads");
    let known: Vec<String> = KNOWN.iter().map(|s| (*s).to_owned()).collect();
    assert_eq!(diffs, known, "the differences from the reference");
    assert_eq!(done["corners"], 4);
    assert_eq!(done["fillers"], 1598);
}
