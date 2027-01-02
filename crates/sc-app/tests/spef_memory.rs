//! The memory of the SPEF file of an extraction does not go with the size of the file.
//!
//! The global allocator counts the bytes of the whole process, so this file is its own test binary with one test.
#![allow(clippy::unwrap_used, reason = "test code")]

use craft_alloc_probe::Live;
use craft_core::geom::Point;
use craft_core::id::NetId;
use craft_db::{Db, ROOT_SCOPE, RcNet, RcNode};
use sc_extract::{CoupledNet, Coupling, Couplings, Extraction, Lacks};

#[global_allocator]
static MEMORY: Live = Live::new();

/// Nets in a row, each with `size` nodes and at each node a resistor and a capacitor to the net before and after it.
fn made_up(count: u32, size: u32) -> (Db, Extraction) {
    let mut db = Db::new();
    let mut t = db.begin();
    let top = t.add_module("top");
    for i in 0..count {
        let net = t.add_net(ROOT_SCOPE, &format!("n{i}"), top).unwrap();
        assert_eq!(net, NetId::new(i));
    }
    let _ = t.commit("nets");
    let nets = (0..count).map(|i| {
        let node = |n| RcNode {
            at: Point {
                x: i32::try_from(n).unwrap(),
                y: i32::try_from(i).unwrap(),
            },
            layer: None,
            pin: None,
        };
        let others = [i.checked_sub(1), Some(i + 1).filter(|o| *o < count)];
        let couplings = others.into_iter().flatten().flat_map(|o| {
            (0..size).map(move |node| Coupling {
                node,
                net: NetId::new(o),
                ff: 0.1 + f64::from(node) * 1e-5,
            })
        });
        CoupledNet {
            net: NetId::new(i),
            couplings: Couplings::ByNode(couplings.collect()),
            rc: RcNet {
                nodes: (0..size).map(node).collect(),
                gnd: vec![0.25; size as usize],
                res: (1..size).map(|n| (n - 1, n, 0.125)).collect(),
                ..RcNet::default()
            },
        }
    });
    let e = Extraction {
        nets: nets.collect(),
        coverage: Vec::new(),
        lacks: Lacks::default(),
        too_small: 0,
        diags: Vec::new(),
    };
    (db, e)
}

/// The most bytes alive at once while the file is written, beside the extraction, and the file.
fn write(count: u32, size: u32) -> (isize, String) {
    let (db, e) = made_up(count, size);
    let snap = db.snapshot();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.spef");
    let before = MEMORY.live();
    MEMORY.reset_peak();
    let coupled = e.coupled_nets().unwrap();
    let nodes: Vec<_> = e.nets.iter().map(|n| (n.net, &n.rc.nodes[..])).collect();
    let names = sc_cmd_io::SpefNets::new(&snap.design, &nodes).unwrap();
    sc_cmd_io::write_spef_nets(
        path.to_str().unwrap(),
        "top",
        &names,
        |i| coupled.cost(i),
        |i| coupled.net(i),
        &craft_kernel::Job::new(None),
    )
    .unwrap();
    let most = MEMORY.peak() - before;
    (most, std::fs::read_to_string(&path).unwrap())
}

/// The file with all nets and all text at once.
fn at_once(count: u32, size: u32) -> String {
    let (db, e) = made_up(count, size);
    let all = e.coupled().unwrap();
    let all: Vec<_> = all.iter().map(|(n, rc)| (*n, rc)).collect();
    let nets = sc_cmd_io::spef_nets(&db.snapshot().design, &all).unwrap();
    let nets: Vec<_> = nets.into_iter().map(|w| w.net).collect();
    let header = sc_spef::SpefHeader {
        design: "top".to_owned(),
        name_map: false,
        ports: Vec::new(),
    };
    sc_spef::write_spef_string(&header, &nets).unwrap()
}

fn bytes(text: &str) -> isize {
    isize::try_from(text.len()).unwrap()
}

/// Breaks when all networks, or the text of all, or the whole text of a large net, are there at once.
#[test]
fn the_memory_does_not_go_with_the_file() {
    const NODES: u32 = 1000;
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(2)
        .build()
        .unwrap();
    MEMORY.start();
    let ((small, small_file), (many, many_file), (large, large_file)) =
        pool.install(|| (write(200, NODES), write(800, NODES), write(3, 300 * NODES)));
    MEMORY.stop();
    let [small_file, many_file] = [small_file, many_file].map(|f| bytes(&f));
    println!("{small} bytes for a file of {small_file}, {many} for one of {many_file}");
    assert!(many_file > 3 * small_file && small_file > 5_000_000);
    // What is kept for the whole is 8 bytes for each node, 4 for each neighbour net of a net and the names.
    let more = many - small;
    assert!(more < 600 * 12 * isize::try_from(NODES).unwrap(), "{more}");
    assert!(more * 10 < many_file - small_file, "{more}");

    // A few nets with very many capacitors, whose text is made in parts.
    println!(
        "{large} bytes for a file of {} with 3 nets",
        large_file.len()
    );
    assert!(2 * large < 3 * bytes(&large_file), "{large}");
    let is_same = large_file == at_once(3, 300 * NODES);
    assert!(is_same, "the parts of a net are not its text");
}
