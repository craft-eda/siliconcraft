//! A small made-up design as a netlist part and a base floorplan part, and helpers.

use std::path::Path;

use craft_api::diag::Diagnostic;
use sc_blocks::{Constraints, Refused, Resolved};
use sc_bundle::{
    Block, Cluster, Floorplan, FloorplanHeader, FloorplanWriter, Hash, Netlist, NetlistWriter,
};
use tempfile::TempDir;

/// The nodes of the design: one per entry, `(w, h, kind, cluster, x, y, fixed, orient)`.
pub(crate) type Node = (i32, i32, u8, i32, i32, i32, u8, u8);

/// The clusters: `top/a`, `top/a/m`, `top/b`, `top/c`.
pub(crate) fn clusters() -> Vec<Cluster> {
    ["top/a", "top/a/m", "top/b", "top/c"]
        .iter()
        .enumerate()
        .map(|(i, p)| Cluster {
            name: format!("c{i}"),
            path: (*p).to_owned(),
        })
        .collect()
}

/// Two cells of `top/a`, two fixed macros of `top/a/m` (100 x 50, the second in `FS`), a cell of
/// `top/b`, a fixed port and a cell of `top/c`.
pub(crate) fn nodes() -> Vec<Node> {
    vec![
        (10, 10, 0, 0, 50, 50, 0, 0),
        (10, 10, 0, 0, 60, 50, 0, 0),
        (100, 50, 1, 1, 100, 100, 1, 0),
        (100, 50, 1, 1, 100, 200, 1, 2),
        (10, 10, 0, 2, 600, 50, 0, 0),
        (0, 0, 2, -1, 0, 500, 1, 0),
        (10, 10, 0, 3, 50, 700, 0, 0),
    ]
}

/// A design on disk: the folder, the netlist part and the base floorplan part.
pub(crate) struct Design {
    pub(crate) dir: TempDir,
    pub(crate) net: Netlist,
    pub(crate) base: Floorplan,
}

/// Writes the netlist and base parts of `nodes` (one net over all nodes, one pin per node at
/// (1, 2)) with the base blocks `blocks` and the extra base columns of `extra`.
pub(crate) fn design_with(
    nodes: &[Node],
    blocks: Vec<Block>,
    extra: impl FnOnce(&FloorplanWriter),
) -> Design {
    design_full(nodes, blocks, None, &clusters(), (1, 2), extra)
}

/// [`design_with`] with node names, the clusters `cl` and the offset of every pin.
pub(crate) fn design_full(
    nodes: &[Node],
    mut blocks: Vec<Block>,
    names: Option<&[&str]>,
    cl: &[Cluster],
    (dx, dy): (i32, i32),
    extra: impl FnOnce(&FloorplanWriter),
) -> Design {
    for (i, b) in blocks.iter_mut().enumerate() {
        b.id = i as u32;
    }
    let dir = tempfile::tempdir().unwrap();
    let n = nodes.len();
    let col = |f: &dyn Fn(&Node) -> i32| nodes.iter().map(f).collect::<Vec<i32>>();
    let w = NetlistWriter::create(&dir.path().join("netlist"), 1).unwrap();
    w.column_all("node_w", &col(&|x| x.0)).unwrap();
    w.column_all("node_h", &col(&|x| x.1)).unwrap();
    w.column_all("node_kind", &nodes.iter().map(|x| x.2).collect::<Vec<u8>>())
        .unwrap();
    w.column_all("node_cluster", &col(&|x| x.3)).unwrap();
    w.column_all("net_start", &[0u64, n as u64]).unwrap();
    w.column_all("pin_node", &(0..n as u32).collect::<Vec<u32>>())
        .unwrap();
    w.column_all("pin_dx", &vec![dx; n]).unwrap();
    w.column_all("pin_dy", &vec![dy; n]).unwrap();
    if let Some(names) = names {
        let mut start = vec![0u64];
        let mut bytes: Vec<u8> = Vec::new();
        for n in names {
            bytes.extend(n.as_bytes());
            start.push(bytes.len() as u64);
        }
        w.column_all("node_name_start", &start).unwrap();
        w.column_all("node_name_bytes", &bytes).unwrap();
    }
    let nh: Hash = w.finish(cl.to_vec()).unwrap();
    let header = FloorplanHeader {
        die: [0, 0, 1000, 1000],
        rows: None,
        blocks,
    };
    let fw = FloorplanWriter::create(&dir.path().join("base"), nh, header.clone()).unwrap();
    fw.column_all("node_x", &col(&|x| x.4)).unwrap();
    fw.column_all("node_y", &col(&|x| x.5)).unwrap();
    fw.column_all(
        "node_fixed",
        &nodes.iter().map(|x| x.6).collect::<Vec<u8>>(),
    )
    .unwrap();
    fw.column_all(
        "node_orient",
        &nodes.iter().map(|x| x.7).collect::<Vec<u8>>(),
    )
    .unwrap();
    let mut boxes = vec![0, 0, 1000, 1000];
    let mut starts = vec![0u32, 1];
    for b in &header.blocks {
        for q in &b.boxes {
            boxes.extend(q);
        }
        starts.push((boxes.len() / 4) as u32);
    }
    let node_block: Vec<i32> = vec![-1; n];
    fw.column_all("node_box", &vec![0u32; n]).unwrap();
    fw.column_all("node_block", &node_block).unwrap();
    fw.column_all("box", &boxes).unwrap();
    if header.blocks.iter().any(|b| b.boxes.len() != 1) {
        fw.column_all("box_set_start", &starts).unwrap();
    }
    extra(&fw);
    fw.finish().unwrap();
    let net = Netlist::open(&dir.path().join("netlist")).unwrap();
    let base = Floorplan::open(&dir.path().join("base")).unwrap();
    Design { dir, net, base }
}

pub(crate) fn design() -> Design {
    design_with(&nodes(), Vec::new(), |_| {})
}

/// The head of a constraint file.
pub(crate) const HEAD: &str = "format = \"sc.blocks\"\nversion = 1\n";

/// Blocks `top/a` (hard, 400 x 400 at the origin) and `top/b` (soft, at (500, 0)).
pub(crate) const AB: &str = "[[block]]\npath = \"top/a\"\nkind = \"hard\"\nat_um = [0, 0]\nsize_um = [400, 400]\norient = \"N\"\n\n[[block]]\npath = \"top/b\"\nkind = \"soft\"\nat_um = [500, 0]\nsize_um = [400, 400]\norient = \"N\"\n";

/// The constraints of `HEAD` and `body`.
pub(crate) fn file(body: &str) -> Constraints {
    Constraints::parse(&format!("{HEAD}{body}")).unwrap()
}

/// Resolves `body` over `d`.
pub(crate) fn resolve(d: &Design, body: &str) -> Result<Resolved, Refused> {
    sc_blocks::resolve(&file(body), &d.net, &d.base)
}

/// The diagnostics of a resolve, the error first when it failed.
pub(crate) fn diags(r: &Result<Resolved, Refused>) -> Vec<Diagnostic> {
    match r {
        Ok(r) => r.notes.clone(),
        Err(f) => std::iter::once(f.error.clone())
            .chain(f.others.clone())
            .collect(),
    }
}

/// Asserts that a diagnostic of `code` holds every one of `parts`.
#[track_caller]
pub(crate) fn has(ds: &[Diagnostic], code: &str, parts: &[&str]) {
    let hit = ds
        .iter()
        .filter(|d| d.code().as_str() == code)
        .find(|d| parts.iter().all(|p| d.message.contains(p)));
    assert!(
        hit.is_some(),
        "no {code} with {parts:?} in: {:#?}",
        ds.iter()
            .map(|d| format!("{} {}", d.code().as_str(), d.message))
            .collect::<Vec<_>>()
    );
}

/// Asserts that no diagnostic has `code`.
#[track_caller]
pub(crate) fn lacks(ds: &[Diagnostic], code: &str) {
    assert!(
        ds.iter().all(|d| d.code().as_str() != code),
        "unexpected {code}: {:?}",
        ds.iter()
            .filter(|d| d.code().as_str() == code)
            .map(|d| d.message.clone())
            .collect::<Vec<_>>()
    );
}

/// Asserts that `r` failed with `code` and a message holding every one of `parts`.
#[track_caller]
pub(crate) fn fails<T: std::fmt::Debug>(r: Result<T, Diagnostic>, code: &str, parts: &[&str]) {
    let d = r.unwrap_err();
    assert_eq!(d.code().as_str(), code, "message: {}", d.message);
    for p in parts {
        assert!(d.message.contains(p), "message `{}` lacks `{p}`", d.message);
    }
}

/// Writes `text` to a file in `dir`.
pub(crate) fn write(dir: &Path, name: &str, text: &str) -> std::path::PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, text).unwrap();
    p
}
