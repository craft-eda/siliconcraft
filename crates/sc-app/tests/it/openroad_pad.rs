//! The gate of the I/O ring: the pad test `skywater130_coyote_tc` of the pinned `OpenROAD`
//! (`src/pad/test/`, needs `SC_OPENROAD_PAD_TEST`), rebuilt with our steps from the same LEF
//! files, against its golden DEF (`defok`) read as it is.
//!
//! The design is the netlist of the test (154 signal pads), the LEF files of its I/O cells and
//! its Liberty file, the die of its `initialize_floorplan`. The rule file is made from the
//! `-location` values of its Tcl script, as they are before the reference snaps them to its site
//! grid, with `snap = "nearest"`; our steps (`floorplan.pin_rules`, `floorplan.place_pads`,
//! `floorplan.finish_io` with every switch on except the bond pads, which the reference does not
//! make, `floorplan.pin_check`, `floorplan.write_pin_rules`) make the supply pads, corners,
//! fillers, terminals and ring nets. Every pad, corner, filler and terminal is compared by
//! position and orientation, and the ring nets by pin against the `SPECIALNETS` of the golden
//! DEF. The differences, with their reasons, are in `KNOWN`.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::collections::{BTreeMap, BTreeSet};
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

/// A set of `(instance, pin)`: one net.
type Net = BTreeSet<(String, String)>;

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

/// The nets of the section `name` (`SPECIALNETS` or `NETS`) of the golden DEF: each name and its
/// `( instance pin )` pairs.
fn golden_nets(text: &str, name: &str) -> Vec<(String, Vec<(String, String)>)> {
    let a = text.find(&format!("\n{name} ")).unwrap();
    let b = text.find(&format!("END {name}")).unwrap();
    let toks: Vec<&str> = text[a..b].split_whitespace().skip(3).collect();
    let mut out: Vec<(String, Vec<(String, String)>)> = Vec::new();
    let mut i = 0;
    let mut fresh = true;
    while i < toks.len() {
        match toks[i] {
            "-" if fresh => {
                out.push((plain(toks[i + 1]), Vec::new()));
                fresh = false;
                i += 2;
            }
            "(" => {
                out.last_mut()
                    .unwrap()
                    .1
                    .push((plain(toks[i + 1]), plain(toks[i + 2])));
                i += 4;
            }
            ";" => {
                fresh = true;
                i += 1;
            }
            _ => i += 1,
        }
    }
    out
}

/// A `place_pad` of the Tcl script: master, row, the `-location` in DBU (as written, before the
/// reference snaps it) and the instance.
#[derive(Debug)]
struct TclPad {
    master: String,
    row: String,
    loc: i64,
    name: String,
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "microns of a script, a few thousand"
)]
fn tcl_pads(text: &str) -> Vec<TclPad> {
    let mut out = Vec::new();
    let (mut master, mut row) = (String::new(), String::new());
    for line in text.lines().map(str::trim) {
        if let Some(m) = line.strip_prefix("-master ") {
            m.trim_end_matches('\\').trim().clone_into(&mut master);
        } else if let Some(r) = line.strip_prefix("-row ") {
            r.trim_end_matches('\\').trim().clone_into(&mut row);
        } else if let Some(l) = line.strip_prefix("-location ") {
            let (v, rest) = l.split_once(' ').unwrap();
            let name = rest.trim().trim_start_matches('{').trim_end_matches('}');
            out.push(TclPad {
                master: master.clone(),
                row: row.clone(),
                loc: (v.parse::<f64>().unwrap() * 1000.0).round() as i64,
                name: plain(name),
            });
        }
    }
    out
}

/// The differences between the reference and our steps that are known, with their reasons.
/// Each is compared by its text.
///
/// - The ring nets: the reference joins the pins of touching instances whose shapes intersect
///   (`connect_by_abutment`), and the filler slices of the test (`s8iom0s8_com_bus_slice_1um`)
///   draw no pin in their LEF, so its nets end at every stretch of fillers. A run of ours is the
///   chain of abutting cells with the fillers, as the ring is built, so every rail of a run is one
///   net. A pad between fillers (every supply pad of the test) touches no cell with a pin, so
///   the reference has no net for its pins at all. The test checks that each net of the
///   reference is inside one of ours and that every pin of ours that is in no net of the
///   reference is on a cell that touches no cell with the same rail; the numbers are the nets of
///   the golden `SPECIALNETS` and `NETS` that are ring nets and ours.
const KNOWN: &[&str] = &[RING_NETS];

const RING_NETS: &str =
    "ring nets: the reference has 302 nets, ours 12: ours joins the cells across the fillers";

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

const DIE: (i64, i64) = (5_400_000, 4_616_330);

/// The coyote design: the netlist, the I/O cells, the die of the test.
fn coyote(reg: &sc_app::Registry, dir: &Path) -> sc_kernel::Ctx {
    let data = data();
    let out = dir.join("io.sclib").display().to_string();
    let mut ctx = new_ctx();
    run(
        reg,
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
        reg,
        "lib.load",
        &mut ctx,
        json!({"corner": "tt", "sclib": [out]}),
    )
    .unwrap();
    run(
        reg,
        "io.read_verilog",
        &mut ctx,
        json!({"files": [data.join("coyote_tc.v")]}),
    )
    .unwrap();
    let mut tx = ctx.db.begin();
    tx.set_die(Some(sc_core::geom::Rect {
        lo: sc_core::geom::Point { x: 0, y: 0 },
        hi: sc_core::geom::Point {
            x: i32::try_from(DIE.0).unwrap(),
            y: i32::try_from(DIE.1).unwrap(),
        },
    }))
    .unwrap();
    let _ = tx.commit("die");
    ctx
}

/// The instances of the design with their cell, position and orientation.
fn components(ctx: &sc_kernel::Ctx) -> BTreeMap<String, Comp> {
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
    ours
}

/// The ring nets of the record as sets of `(instance, pin)`, one for each rail of each run.
fn our_rails(ctx: &sc_kernel::Ctx) -> BTreeSet<BTreeSet<(String, String)>> {
    let snap = ctx.db.snapshot();
    let nets = sc_floorplan::ring::ring_net_conns(&snap.design).unwrap();
    nets.into_iter()
        .map(|n| n.conns.into_iter().collect())
        .collect()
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
    let tcl = std::fs::read_to_string(data.join("coyote_tc.tcl")).unwrap();
    let comps = golden_components(&golden);
    let pins = golden_pins(&golden);
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = coyote(&reg, dir.path());

    // The rule file from the `-location` of the script, before the reference snaps it.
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
    // The location is the lower edge of the pad along the row, from the lower left of the die.
    // Our positions run counter-clockwise from the guide start, so on the top and left guides
    // they are measured from the far end: the pad is `along` long (its drawn width).
    let guide_and_pos = |p: &TclPad| -> (&'static str, i64) {
        let along = size_of[&p.master].0;
        match p.row.as_str() {
            "IO_SOUTH" => ("bottom", p.loc),
            "IO_EAST" => ("right", p.loc),
            "IO_NORTH" => ("top", DIE.0 - (p.loc + along)),
            "IO_WEST" => ("left", DIE.1 - (p.loc + along)),
            r => panic!("row {r}"),
        }
    };
    let mut rules = String::from(
        "[io]\noffset_um = 0.0\nsnap = \"nearest\"\n\n[io_cells]\ncorner = \"sky130_fd_io__corner_bus_overlay\"\nfillers = [\"s8iom0s8_com_bus_slice_1um\"]\nbond_side = \"north\"\nio_power = \"sky130_fd_io__top_power_hvc_wpad\"\nio_ground = \"sky130_fd_io__top_ground_hvc_wpad\"\n\n[io_supply_nets]\nio_power = \"VDDIO\"\nio_ground = \"VSSIO\"\n\n[io_ring_nets]\nVDDIO = \"VDDIO\"\nVSSIO = \"VSSIO\"\nVCCD = \"VCCD\"\nVCCHIB = \"VCCHIB\"\nVDDA = \"VDDA\"\nVDDIO_Q = \"VDDIO_Q\"\nVSSA = \"VSSA\"\nVSSD = \"VSSD\"\nVSSIO_Q = \"VSSIO_Q\"\nVSWITCH = \"VSWITCH\"\nAMUXBUS_A = \"RING_AMUXBUS_A\"\nAMUXBUS_B = \"RING_AMUXBUS_B\"\n\n",
    );
    let placed_pads = tcl_pads(&tcl);
    assert_eq!(placed_pads.len(), 214, "154 signal pads and 60 supply pads");
    for p in &placed_pads {
        let (guide, pos) = guide_and_pos(p);
        if let Some(port) = pad_port.get(&p.name) {
            let _ = write!(
                rules,
                "[[io_pad]]\nport = \"{port}\"\nguide = \"{guide}\"\nat_um = {}\n\n",
                um(pos)
            );
        } else {
            let role = if p.master.contains("power") {
                "io_power"
            } else {
                "io_ground"
            };
            let _ = write!(
                rules,
                "[[io_supply]]\nname = \"{}\"\nrole = \"{role}\"\nguide = \"{guide}\"\nat_um = {}\n\n",
                p.name,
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
    // The reference makes no bond pad: the pad pin is the terminal.
    let done = run(
        &reg,
        "floorplan.finish_io",
        &mut ctx,
        json!({"fill": true, "corners": true, "bond_pads": false, "connect": true}),
    )
    .unwrap();

    // (a) `pin_check` is clean on the finished ring: no error of any kind.
    let _ = ctx.env.events.take_sorted();
    run(
        &reg,
        "floorplan.pin_check",
        &mut ctx,
        json!({"require": "clean"}),
    )
    .unwrap();
    let (found, _) = ctx.env.events.take_sorted();
    let errors: Vec<String> = found
        .into_iter()
        .map(|(_, _, d)| d)
        .filter(|d| d.severity() == sc_api::diag::Severity::Error)
        .map(|d| format!("{}: {}", d.code().as_str(), d.message))
        .collect();
    assert_eq!(errors, Vec::<String>::new(), "pin_check is clean");

    // Compare.
    let ours = components(&ctx);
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
    let snap = ctx.db.snapshot();
    let d = &snap.design;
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
    drop(snap);

    // (c) The ring nets by pin: the pins of the golden `SPECIALNETS` and `NETS` that are ring nets
    // (`<instance>.<pin>_RING` and the analog buses), against ours. The corners and fillers are
    // named by position in our design: the reference names map to ours by cell, position and
    // orientation.
    let to_ours: BTreeMap<String, String> = comps
        .iter()
        .filter(|(n, _)| n.starts_with("IO_"))
        .filter_map(|(n, c)| {
            ours.iter()
                .find(|(_, o)| *o == c)
                .map(|(m, _)| (n.clone(), m.clone()))
        })
        .collect();
    // The ring nets are in `SPECIALNETS` (those that carry a use) and in `NETS` (the others).
    let reference: BTreeSet<BTreeSet<(String, String)>> = golden_nets(&golden, "SPECIALNETS")
        .into_iter()
        .chain(golden_nets(&golden, "NETS"))
        .filter(|(n, c)| {
            (n.ends_with("_RING") || n.starts_with("AMUXBUS_"))
                && !c.is_empty()
                && c.iter().all(|(i, _)| i != "PIN")
        })
        .map(|(_, conns)| {
            conns
                .into_iter()
                .map(|(i, p)| (to_ours.get(&i).cloned().unwrap_or(i), p))
                .collect()
        })
        .collect();
    let mine = our_rails(&ctx);
    // The reference joins the pins of touching instances, and the filler slices draw no pin, so
    // its nets end at every stretch of fillers; ours is one net for each rail of a run. So each
    // net of the reference must lie inside one of ours, and each of ours must be the union of the
    // nets of the reference inside it.
    let mut inside: BTreeMap<&Net, Net> = BTreeMap::new();
    let mut crossing = 0;
    let mut first_crossing = String::new();
    for r in &reference {
        let pin = r.iter().next().unwrap();
        match mine.iter().find(|o| o.contains(pin)) {
            Some(o) if r.is_subset(o) => inside.entry(o).or_default().extend(r.iter().cloned()),
            _ => {
                crossing += 1;
                if first_crossing.is_empty() {
                    first_crossing = format!("{} {}", pin.0, pin.1);
                }
            }
        }
    }
    // The pins of ours that no net of the reference has are those of a cell that touches no cell
    // with the same rail: the reference joins touching cells only, and a cell between fillers
    // has no touching neighbour with a pin.
    let boxes: BTreeMap<String, Rect4> = {
        let snap = ctx.db.snapshot();
        let libs = snap.design.libs.as_deref().unwrap();
        ours.iter()
            .map(|(n, c)| {
                let m = libs.master(libs.cell(&c.master).unwrap());
                let (w, h) = (i64::from(m.size.x), i64::from(m.size.y));
                let (w, h) = if matches!(c.orient.as_str(), "E" | "W" | "FE" | "FW") {
                    (h, w)
                } else {
                    (w, h)
                };
                (n.clone(), (c.at.0, c.at.1, c.at.0 + w, c.at.1 + h))
            })
            .collect()
    };
    let touch = |a: Rect4, b: Rect4| {
        let ov = |l0: i64, h0: i64, l1: i64, h1: i64| h0.min(h1) - l0.max(l1);
        ((a.2 == b.0 || b.2 == a.0) && ov(a.1, a.3, b.1, b.3) > 0)
            || ((a.3 == b.1 || b.3 == a.1) && ov(a.0, a.2, b.0, b.2) > 0)
    };
    let mut uncovered = 0;
    let mut isolated = 0;
    for o in &mine {
        let covered = inside.get(o).cloned().unwrap_or_default();
        for (x, pin) in o.difference(&covered) {
            let neighbour = o
                .iter()
                .any(|(y, q)| q == pin && y != x && touch(boxes[x], boxes[y]));
            if neighbour {
                uncovered += 1;
            } else {
                isolated += 1;
            }
        }
    }
    assert!(
        isolated > 0,
        "pins of cells between fillers are in ours only"
    );
    if crossing > 0 || uncovered > 0 {
        diffs.push(format!(
            "ring nets: {crossing} nets of the reference are not inside one of ours (first at {first_crossing}) and {uncovered} pins of ours touch a cell with the same rail and are in no net of the reference"
        ));
    } else if reference.len() != mine.len() {
        diffs.push(format!(
            "ring nets: the reference has {} nets, ours {}: ours joins the cells across the fillers",
            reference.len(),
            mine.len()
        ));
    }

    // Every pad port has a terminal, and only those.
    assert_eq!(done["terminals"], 154);
    assert_eq!(terminals, 154, "a terminal for each pad port");
    assert_eq!(pads, 214, "154 signal pads and 60 supply pads");
    let known: Vec<String> = KNOWN.iter().map(|s| (*s).to_owned()).collect();
    assert_eq!(diffs, known, "the differences from the reference");
    assert_eq!(done["corners"], 4);
    assert_eq!(done["fillers"], 1598);

    // (d) The write-back round trip: the pins and pads written as a rule file, read on a second
    // design with the same netlist and die and placed again, give the same positions; the file
    // written from that design is the same text.
    let out = dir.path().join("written.toml");
    run(
        &reg,
        "floorplan.write_pin_rules",
        &mut ctx,
        json!({"out": out}),
    )
    .unwrap();
    let dir2 = tempfile::tempdir().unwrap();
    let mut ctx2 = coyote(&reg, dir2.path());
    run(&reg, "floorplan.pin_rules", &mut ctx2, json!({"file": out})).unwrap();
    run(
        &reg,
        "floorplan.place_pads",
        &mut ctx2,
        json!({"require": "clean"}),
    )
    .unwrap();
    let again = components(&ctx2);
    for (name, c) in comps.iter().filter(|(n, _)| !n.starts_with("IO_")) {
        assert_eq!(again.get(name), Some(c), "{name} after the round trip");
    }
    let out2 = dir2.path().join("again.toml");
    run(
        &reg,
        "floorplan.write_pin_rules",
        &mut ctx2,
        json!({"out": out2}),
    )
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(&out).unwrap(),
        std::fs::read_to_string(&out2).unwrap(),
        "the file written from the second design is the same"
    );
}
