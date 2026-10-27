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

use sc_api::diag::Diagnostic;
use sc_core::geom::Point;
use sc_db::library::model::Library;
use sc_db::{Db, LibSet, LoadedLib};
use sc_io::bookshelf::{
    Bookshelf, load, masters, read_nets, read_nodes, read_pl, read_scl, site_size,
};
use sc_kernel::Job;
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
pub fn start(m: &PlaceModel) -> (Vec<Point>, Vec<sc_core::geom::Orient>) {
    (m.objs.at.clone(), m.objs.orient.clone())
}

/// The instance of node `name`.
pub fn inst(db: &Db, name: &str) -> sc_core::id::InstId {
    let snap = db.snapshot();
    let d = &snap.design;
    (0..d.insts.len())
        .find(|&i| &**d.names.get(d.insts.name.get(i).raw()) == name)
        .map_or_else(|| panic!("no instance {name}"), sc_core::id::InstId::new)
}

/// The object index of node `name` in `m`.
pub fn obj(m: &PlaceModel, name: &str) -> usize {
    m.objs
        .name
        .iter()
        .position(|n| &**n == name)
        .unwrap_or_else(|| panic!("no object {name}"))
}
