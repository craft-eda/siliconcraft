//! A small valid bundle and helpers that change one thing in it.

use std::path::Path;

use craft_api::diag::Diagnostic;
use craft_core::geom::Orient;
use sc_bundle::{
    Block, BlockKind, Cluster, FloorplanHeader, FloorplanWriter, Hash, NetlistWriter, ResultWriter,
    Routing, Rows,
};
use serde_json::Value;

/// Three nodes (a cell, a macro, a port), two nets, five pins, two clusters.
pub(crate) struct Net {
    pub(crate) node_w: Vec<i32>,
    pub(crate) node_h: Vec<i32>,
    pub(crate) node_kind: Vec<u8>,
    pub(crate) node_cluster: Vec<i32>,
    pub(crate) net_start: Vec<u64>,
    pub(crate) pin_node: Vec<u32>,
    pub(crate) pin_dx: Vec<i32>,
    pub(crate) pin_dy: Vec<i32>,
}

pub(crate) fn net() -> Net {
    Net {
        node_w: vec![10, 200, 0],
        node_h: vec![20, 100, 0],
        node_kind: vec![0, 1, 2],
        node_cluster: vec![0, 1, -1],
        net_start: vec![0, 3, 5],
        pin_node: vec![0, 1, 2, 0, 1],
        pin_dx: vec![1, 50, 0, 9, 150],
        pin_dy: vec![2, 60, 0, 19, 40],
    }
}

pub(crate) fn clusters() -> Vec<Cluster> {
    vec![
        Cluster {
            name: "c0".into(),
            path: "top/a".into(),
        },
        Cluster {
            name: "c1".into(),
            path: "top/b".into(),
        },
    ]
}

/// Writes the netlist of `n` into `dir` with optional extra columns; returns the manifest hash.
pub(crate) fn write_netlist_with(dir: &Path, n: &Net, extra: impl FnOnce(&NetlistWriter)) -> Hash {
    let w = NetlistWriter::create(dir, 1000).unwrap();
    w.column_all("node_w", &n.node_w).unwrap();
    w.column_all("node_h", &n.node_h).unwrap();
    w.column_all("node_kind", &n.node_kind).unwrap();
    w.column_all("node_cluster", &n.node_cluster).unwrap();
    w.column_all("net_start", &n.net_start).unwrap();
    w.column_all("pin_node", &n.pin_node).unwrap();
    w.column_all("pin_dx", &n.pin_dx).unwrap();
    w.column_all("pin_dy", &n.pin_dy).unwrap();
    extra(&w);
    w.finish(clusters()).unwrap()
}

pub(crate) fn write_netlist(dir: &Path) -> Hash {
    write_netlist_with(dir, &net(), |_| {})
}

pub(crate) fn header() -> FloorplanHeader {
    FloorplanHeader {
        die: [0, 0, 1000, 1000],
        rows: Some(Rows {
            height: 20,
            site: 2,
            count: 10,
            x0: 0,
            y0: 0,
            sites: 500,
        }),
        blocks: vec![
            Block {
                id: 0,
                path: "top/a".into(),
                parent: None,
                master: None,
                orient: Orient::N,
                boxes: vec![[0, 0, 400, 400]],
                kind: BlockKind::Hard,
                density_cap: None,
                routing: Some(Routing::Feedthrough { h: 1.5, v: 2.0 }),
            },
            Block {
                id: 1,
                path: "top/b".into(),
                parent: None,
                master: Some("m".into()),
                orient: Orient::FS,
                boxes: vec![[500, 0, 900, 200], [500, 200, 700, 400]],
                kind: BlockKind::Soft,
                density_cap: Some(0.5),
                routing: Some(Routing::Closed),
            },
        ],
    }
}

/// Floorplan columns of the fixture: die box 0, block 0 box 1, block 1 boxes 2 and 3.
pub(crate) struct Fp {
    pub(crate) node_x: Vec<i32>,
    pub(crate) node_y: Vec<i32>,
    pub(crate) node_fixed: Vec<u8>,
    pub(crate) node_orient: Vec<u8>,
    pub(crate) node_box: Vec<u32>,
    pub(crate) r#box: Vec<i32>,
    pub(crate) node_block: Vec<i32>,
    pub(crate) box_set_start: Vec<u32>,
}

pub(crate) fn fp() -> Fp {
    Fp {
        node_x: vec![5, 500, 0],
        node_y: vec![5, 0, 500],
        node_fixed: vec![0, 1, 1],
        node_orient: vec![0, 2, 0],
        node_box: vec![1, 2, 0],
        r#box: vec![
            0, 0, 1000, 1000, 0, 0, 400, 400, 500, 0, 900, 200, 500, 200, 700, 400,
        ],
        node_block: vec![0, 1, -1],
        box_set_start: vec![0, 1, 2, 4],
    }
}

pub(crate) fn write_floorplan_with(
    dir: &Path,
    netlist: Hash,
    f: &Fp,
    extra: impl FnOnce(&FloorplanWriter),
) -> Hash {
    let w = FloorplanWriter::create(dir, netlist, header()).unwrap();
    w.column_all("node_x", &f.node_x).unwrap();
    w.column_all("node_y", &f.node_y).unwrap();
    w.column_all("node_fixed", &f.node_fixed).unwrap();
    w.column_all("node_orient", &f.node_orient).unwrap();
    w.column_all("node_box", &f.node_box).unwrap();
    w.column_all("box", &f.r#box).unwrap();
    w.column_all("node_block", &f.node_block).unwrap();
    w.column_all("box_set_start", &f.box_set_start).unwrap();
    extra(&w);
    w.finish().unwrap()
}

pub(crate) fn write_result(
    dir: &Path,
    netlist: Hash,
    floorplan: Hash,
    trace: Option<&str>,
) -> Hash {
    let w = ResultWriter::create(dir, netlist, floorplan).unwrap();
    w.column_all("pos_x", &[7, 500, 0]).unwrap();
    w.column_all("pos_y", &[8, 0, 500]).unwrap();
    w.put_file("trace.txt", b"iteration 1\n").unwrap();
    let mut metrics = serde_json::Map::new();
    metrics.insert("hpwl".into(), Value::from(1234));
    w.finish(metrics, trace.map(str::to_owned)).unwrap()
}

/// Reads, changes and writes back a JSON manifest.
pub(crate) fn edit_json(path: &Path, f: impl FnOnce(&mut Value)) {
    let mut v: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    f(&mut v);
    std::fs::write(path, serde_json::to_vec_pretty(&v).unwrap()).unwrap();
}

/// Asserts that `r` failed with `code` and a message that holds every one of `parts`.
#[track_caller]
pub(crate) fn fails<T>(r: Result<T, Diagnostic>, code: &str, parts: &[&str]) {
    let Err(d) = r else {
        panic!("expected {code}, got success")
    };
    assert_eq!(d.code().as_str(), code, "message: {}", d.message);
    for p in parts {
        assert!(d.message.contains(p), "message `{}` lacks `{p}`", d.message);
    }
}
