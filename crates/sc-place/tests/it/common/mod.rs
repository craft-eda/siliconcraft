//! Fixtures: designs built from Bookshelf text, then edited with transactions.

#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::must_use_candidate,
    reason = "test helpers"
)]

use std::fmt::Write as _;
use std::sync::Arc;

use craft_api::diag::Diagnostic;
use craft_core::geom::Point;
use craft_db::library::model::Library;
use craft_db::{Db, LibSet, LoadedLib};
use craft_kernel::Job;
use sc_bookshelf::{Bookshelf, masters, read_nets, read_nodes, read_pl, read_scl};
use sc_io::bookshelf::{load, site_size};
use sc_libbuild::{SyntheticKnobs, build_synthetic, source};
use sc_place::PlaceModel;

/// The four Bookshelf files of a design.
#[derive(Debug)]
pub struct Parts {
    pub nodes: String,
    pub nets: String,
    pub pl: String,
    pub scl: String,
}

/// A row: `(y, height, site width, x origin, number of sites)`.
pub type Row = (i32, i32, i32, i32, u32);

/// A `.scl` file with the given rows, all north.
pub fn scl(rows: &[Row]) -> String {
    let mut s = format!("UCLA scl 1.0\nNumRows : {}\n", rows.len());
    for &(y, h, w, x0, n) in rows {
        write!(
            s,
            "CoreRow Horizontal\n Coordinate : {y}\n Height : {h}\n Sitewidth : {w}\n \
             Sitespacing : {w}\n Siteorient : 1\n Sitesymmetry : 1\n \
             SubrowOrigin : {x0} NumSites : {n}\nEnd\n"
        )
        .unwrap();
    }
    s
}

/// A `.nodes` file from `(name, width, height, terminal)`.
pub fn nodes(list: &[(&str, i32, i32, bool)]) -> String {
    let t = list.iter().filter(|n| n.3).count();
    let mut s = format!(
        "UCLA nodes 1.0\nNumNodes : {}\nNumTerminals : {t}\n",
        list.len()
    );
    for &(n, w, h, term) in list {
        writeln!(s, "\t{n}\t{w}\t{h}{}", if term { "\tterminal" } else { "" }).unwrap();
    }
    s
}

/// A `.nets` file from nets, each a list of `(node, offset x, offset y)` from the node centre.
pub fn nets(list: &[&[(&str, f64, f64)]]) -> String {
    let pins: usize = list.iter().map(|n| n.len()).sum();
    let mut s = format!(
        "UCLA nets 1.0\nNumNets : {}\nNumPins : {pins}\n",
        list.len()
    );
    for (i, net) in list.iter().enumerate() {
        writeln!(s, "NetDegree : {} n{i}", net.len()).unwrap();
        for &(node, ox, oy) in *net {
            writeln!(s, "\t{node} B : {ox} {oy}").unwrap();
        }
    }
    s
}

/// A `.pl` file from `(name, x, y, fixed)`, all north.
pub fn pl(list: &[(&str, i32, i32, bool)]) -> String {
    let mut s = String::from("UCLA pl 1.0\n");
    for &(n, x, y, fixed) in list {
        writeln!(s, "{n} {x} {y} : N{}", if fixed { " /FIXED" } else { "" }).unwrap();
    }
    s
}

/// The design of `parts` in a database, loaded as the commands load Bookshelf. `tweak` edits the
/// synthetic library before it is wrapped.
pub fn load_db(parts: &Parts, tweak: impl FnOnce(&mut Library)) -> Db {
    let b = Bookshelf {
        nodes: read_nodes(parts.nodes.as_bytes(), "t.nodes").unwrap().0,
        nets: read_nets(parts.nets.as_bytes(), "t.nets").unwrap().0,
        places: read_pl(parts.pl.as_bytes(), "t.pl").unwrap().0,
        rows: read_scl(parts.scl.as_bytes(), "t.scl").unwrap().0,
    };
    let m = masters(&b).unwrap();
    let site = site_size(&b).unwrap().unwrap_or((1.0, 1.0));
    let mut built =
        build_synthetic(&source("t", &m, site), &[], &SyntheticKnobs::default(), "t").unwrap();
    tweak(&mut built.library);
    let libs = LibSet::from_libraries(
        "tt",
        vec![LoadedLib {
            path: "t.sclib".to_owned(),
            digest: built.digest,
            library: Arc::new(built.library),
        }],
    )
    .unwrap();
    let mut db = Db::new();
    let mut t = db.begin();
    load(&b, &m, libs, "top", &mut t).unwrap_or_else(|e| panic!("{e:?}"));
    let _ = t.commit("load");
    db
}

/// Turns the synthetic library of a Bookshelf design into one of standard cells of mixed
/// heights on rows of height `row_h`: in every master a whole number of rows tall the pin `p1`
/// becomes the power pin and `p2` the ground pin, with shapes on the row boundaries of the
/// cell, ground and power in turn from the lower edge. A master of an even number of rows
/// starts with power when `power_low(width)` holds, so it fits the flipped rows; every other
/// master starts with ground. The loader takes only the pins `p<i>` of the nets, so every node
/// must be on three nets ([`nets`]) for its master to have the two pins.
pub fn rails(lib: &mut Library, row_h: i32, power_low: &dyn Fn(i32) -> bool) {
    use craft_core::geom::Rect;
    use craft_db::library::model::{PinUse, Shape};
    assert!(lib.masters.iter().any(|m| m.size.y == row_h), "row height");
    for m in &mut lib.masters {
        if m.size.y % row_h != 0 || m.size.y == 0 {
            continue;
        }
        let (rows, width) = (m.size.y / row_h, m.size.x);
        let first_power = rows % 2 == 0 && power_low(width);
        for (name, use_, power) in [("p1", PinUse::Power, true), ("p2", PinUse::Ground, false)] {
            let pin = m.pins.iter_mut().find(|p| p.name == name).unwrap();
            let layer = pin.shapes[0].layer;
            pin.use_ = use_;
            pin.shapes = (0..=rows)
                .filter(|k| (k % 2 == 0) == (power == first_power))
                .map(|k| Shape {
                    layer,
                    rect: Rect::new(
                        Point {
                            x: 0,
                            y: k * row_h - 1,
                        },
                        Point {
                            x: width,
                            y: k * row_h + 1,
                        },
                    ),
                    mask: None,
                })
                .collect();
        }
    }
}

/// A design with the default library.
pub fn design(parts: &Parts) -> Db {
    load_db(parts, |_| {})
}

/// The model of the latest snapshot.
pub fn model(db: &Db) -> (PlaceModel, Vec<Diagnostic>) {
    PlaceModel::build(&db.snapshot(), &Job::new(None)).unwrap()
}

/// The error of building the model of the latest snapshot.
pub fn model_err(db: &Db) -> Diagnostic {
    PlaceModel::build(&db.snapshot(), &Job::new(None)).unwrap_err()
}

/// The codes of some diagnostics.
pub fn codes(d: &[Diagnostic]) -> Vec<&str> {
    d.iter().map(|d| d.code().as_str()).collect()
}

/// The initial positions of the model, as the snapshot holds them.
pub fn start(m: &PlaceModel) -> (Vec<Point>, Vec<craft_core::geom::Orient>) {
    (m.objs.at.clone(), m.objs.orient.clone())
}

/// The instance of node `name`.
pub fn inst(db: &Db, name: &str) -> craft_core::id::InstId {
    let snap = db.snapshot();
    let d = &snap.design;
    (0..d.insts.len())
        .find(|&i| &*d.inst_name(i) == name)
        .map_or_else(|| panic!("no instance {name}"), craft_core::id::InstId::new)
}

/// The object index of node `name` in `m`.
pub fn obj(m: &PlaceModel, name: &str) -> usize {
    m.objs
        .name
        .iter()
        .position(|n| &**n == name)
        .unwrap_or_else(|| panic!("no object {name}"))
}

/// A synthetic standard-cell design for global placement: `n` movable cells of width 2, 4 or 6
/// and height 4 on rows of height 4 and site width 1, about 70 percent full, nets of 2 to 4
/// pins between cells close in index, and 16 fixed terminals of 2 by 2 on the bottom and top
/// rows, each on a net with one cell. Every cell starts at the origin. `seed` picks the sizes
/// and the nets.
pub fn synthetic(n: usize, seed: u64) -> Parts {
    synthetic_at(n, seed, 70)
}

/// [`synthetic`] with the core about `percent` percent full.
#[allow(clippy::many_single_char_names, reason = "short loop variables")]
pub fn synthetic_at(n: usize, seed: u64, percent: i64) -> Parts {
    let mut s = seed;
    let mut next = move || {
        s = s
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        usize::try_from(s >> 33).unwrap()
    };
    let widths: Vec<i32> = (0..n)
        .map(|_| 2 + 2 * i32::try_from(next() % 3).unwrap())
        .collect();
    let area: i64 = widths.iter().map(|&w| i64::from(w) * 4).sum();
    // A square core of side `side` (a multiple of the row height 4) at about `percent` percent.
    let mut side = 8_i64;
    while side * side * percent < area * 100 {
        side += 4;
    }
    let names: Vec<String> = (0..n).map(|i| format!("c{i}")).collect();
    let terms: Vec<String> = (0..16).map(|i| format!("t{i}")).collect();
    let mut spec: Vec<(&str, i32, i32, bool)> = names
        .iter()
        .zip(&widths)
        .map(|(c, &w)| (c.as_str(), w, 4, false))
        .collect();
    let mut at: Vec<(&str, i32, i32, bool)> =
        names.iter().map(|c| (c.as_str(), 0, 0, false)).collect();
    let side32 = i32::try_from(side).unwrap();
    for (k, t) in terms.iter().enumerate() {
        let k = i32::try_from(k).unwrap();
        let x = (k % 8) * (side32 / 8) + 1;
        let y = if k < 8 { 0 } else { side32 - 4 };
        spec.push((t.as_str(), 2, 2, true));
        at.push((t.as_str(), x, y, true));
    }
    let mut net_list: Vec<Vec<(&str, f64, f64)>> = Vec::new();
    for i in 0..n {
        let degree = 2 + next() % 3;
        let mut pins = vec![(names[i].as_str(), 0.0, 0.0)];
        for _ in 1..degree {
            let j = (i + 1 + next() % 20) % n;
            if pins.iter().all(|p| p.0 != names[j]) {
                pins.push((names[j].as_str(), 0.0, 0.0));
            }
        }
        if pins.len() >= 2 {
            net_list.push(pins);
        }
    }
    for t in &terms {
        let c = next() % n;
        net_list.push(vec![(t.as_str(), 0.0, 0.0), (names[c].as_str(), 0.0, 0.0)]);
    }
    let refs: Vec<&[(&str, f64, f64)]> = net_list.iter().map(Vec::as_slice).collect();
    let rows: Vec<Row> = (0..side32 / 4)
        .map(|r| (r * 4, 4, 1, 0, u32::try_from(side).unwrap()))
        .collect();
    Parts {
        nodes: nodes(&spec),
        nets: nets(&refs),
        pl: pl(&at),
        scl: scl(&rows),
    }
}

/// A synthetic mixed-size design: `n` movable cells of width 2, 4 or 6 and height 4 and
/// `macros` movable macros of width 8, 12 or 16 and height 8 (two rows), on rows of height 4 and
/// site width 1, about 70 percent full. Nets of 2 to 4 pins join cells close in index; each
/// macro has four 2-pin nets to random cells with pins off its centre; 16 fixed 2 by 2
/// terminals on the bottom and top rows each have a net to one cell. Every object starts at
/// the origin. `seed` picks the sizes and the nets.
#[allow(clippy::many_single_char_names, reason = "short loop variables")]
pub fn synthetic_mixed(n: usize, macros: usize, seed: u64) -> Parts {
    let mut s = seed;
    let mut next = move || {
        s = s
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        usize::try_from(s >> 33).unwrap()
    };
    let widths: Vec<i32> = (0..n)
        .map(|_| 2 + 2 * i32::try_from(next() % 3).unwrap())
        .collect();
    let mwidths: Vec<i32> = (0..macros)
        .map(|_| 8 + 4 * i32::try_from(next() % 3).unwrap())
        .collect();
    let area: i64 = widths.iter().map(|&w| i64::from(w) * 4).sum::<i64>()
        + mwidths.iter().map(|&w| i64::from(w) * 8).sum::<i64>();
    let mut side = 24_i64;
    while side * side * 7 < area * 10 {
        side += 4;
    }
    let names: Vec<String> = (0..n).map(|i| format!("c{i}")).collect();
    let mnames: Vec<String> = (0..macros).map(|i| format!("m{i}")).collect();
    let terms: Vec<String> = (0..16).map(|i| format!("t{i}")).collect();
    let mut spec: Vec<(&str, i32, i32, bool)> = names
        .iter()
        .zip(&widths)
        .map(|(c, &w)| (c.as_str(), w, 4, false))
        .collect();
    spec.extend(
        mnames
            .iter()
            .zip(&mwidths)
            .map(|(c, &w)| (c.as_str(), w, 8, false)),
    );
    let mut at: Vec<(&str, i32, i32, bool)> = names
        .iter()
        .chain(&mnames)
        .map(|c| (c.as_str(), 0, 0, false))
        .collect();
    let side32 = i32::try_from(side).unwrap();
    for (k, t) in terms.iter().enumerate() {
        let k = i32::try_from(k).unwrap();
        let x = (k % 8) * (side32 / 8) + 1;
        let y = if k < 8 { 0 } else { side32 - 4 };
        spec.push((t.as_str(), 2, 2, true));
        at.push((t.as_str(), x, y, true));
    }
    let mut net_list: Vec<Vec<(&str, f64, f64)>> = Vec::new();
    for i in 0..n {
        let degree = 2 + next() % 3;
        let mut pins = vec![(names[i].as_str(), 0.0, 0.0)];
        for _ in 1..degree {
            let j = (i + 1 + next() % 20) % n;
            if pins.iter().all(|p| p.0 != names[j]) {
                pins.push((names[j].as_str(), 0.0, 0.0));
            }
        }
        if pins.len() >= 2 {
            net_list.push(pins);
        }
    }
    for mname in &mnames {
        for (ox, oy) in [(-2.0, -2.0), (2.0, -2.0), (-2.0, 2.0), (2.0, 2.0)] {
            let c = next() % n;
            net_list.push(vec![
                (mname.as_str(), ox, oy),
                (names[c].as_str(), 0.0, 0.0),
            ]);
        }
    }
    for t in &terms {
        let c = next() % n;
        net_list.push(vec![(t.as_str(), 0.0, 0.0), (names[c].as_str(), 0.0, 0.0)]);
    }
    let refs: Vec<&[(&str, f64, f64)]> = net_list.iter().map(Vec::as_slice).collect();
    let rows: Vec<Row> = (0..side32 / 4)
        .map(|r| (r * 4, 4, 1, 0, u32::try_from(side).unwrap()))
        .collect();
    Parts {
        nodes: nodes(&spec),
        nets: nets(&refs),
        pl: pl(&at),
        scl: scl(&rows),
    }
}
