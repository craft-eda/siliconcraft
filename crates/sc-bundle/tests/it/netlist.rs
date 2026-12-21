//! The netlist part and the checks every column of every part shares.

use std::fs::OpenOptions;

use sc_bundle::{MANIFEST_CAP, NETLIST_FILE, Netlist, NetlistHeader, NetlistWriter};
use serde_json::json;

use crate::fixture::{edit_json, fails, net, write_netlist, write_netlist_with};

#[test]
fn round_trip() {
    let d = tempfile::tempdir().unwrap();
    let n0 = net();
    let hash = write_netlist_with(d.path(), &n0, |w| {
        w.column_all("net_weight", &[1.0f32, 2.5]).unwrap();
        w.column_all("node_name_start", &[0u64, 1, 3, 3]).unwrap();
        w.column_all("node_name_bytes", b"abc").unwrap();
    });
    let n = Netlist::open(d.path()).unwrap();
    assert_eq!(n.manifest_hash(), hash);
    assert_eq!((n.nodes(), n.nets(), n.pins()), (3, 2, 5));
    assert_eq!(n.dbu_per_um(), 1000);
    assert_eq!(n.node_w(), n0.node_w);
    assert_eq!(n.node_h(), n0.node_h);
    assert_eq!(n.node_kind(), n0.node_kind);
    assert_eq!(n.node_cluster(), n0.node_cluster);
    assert_eq!(n.net_start(), n0.net_start);
    assert_eq!(n.pin_node(), n0.pin_node);
    assert_eq!(n.pin_dx(), n0.pin_dx);
    assert_eq!(n.pin_dy(), n0.pin_dy);
    assert_eq!(n.net_weight(), Some(&[1.0f32, 2.5][..]));
    assert_eq!(n.clusters()[1].path, "top/b");
    let names = n.read_node_names().unwrap().unwrap();
    assert_eq!(names.get(0), Some(&b"a"[..]));
    assert_eq!(names.get(1), Some(&b"bc"[..]));
    assert_eq!(names.get(2), Some(&b""[..]));
    assert_eq!(names.get(3), None);
    // The header alone, and the node columns alone, agree with the whole part.
    let h = NetlistHeader::read(d.path()).unwrap();
    assert_eq!(h.manifest_hash(), hash);
    assert_eq!(h.counts().pins, 5);
    let nodes = h.read_nodes().unwrap();
    assert_eq!(nodes.kind, n0.node_kind);
    // The manifest hash is the hash of the bytes of `netlist.json`.
    let bytes = std::fs::read(d.path().join(NETLIST_FILE)).unwrap();
    assert_eq!(*blake3::hash(&bytes).as_bytes(), hash);
}

#[test]
fn writing_twice_gives_the_same_bytes() {
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    assert_eq!(write_netlist(a.path()), write_netlist(b.path()));
}

#[test]
fn manifest_not_json() {
    let d = tempfile::tempdir().unwrap();
    write_netlist(d.path());
    std::fs::write(d.path().join(NETLIST_FILE), "{ not json").unwrap();
    fails(Netlist::open(d.path()), "BND0001", &["netlist.json"]);
}

#[test]
fn manifest_unknown_field() {
    let d = tempfile::tempdir().unwrap();
    write_netlist(d.path());
    edit_json(&d.path().join(NETLIST_FILE), |v| v["extra"] = json!(1));
    fails(
        Netlist::open(d.path()),
        "BND0001",
        &["unknown field `extra`"],
    );
}

#[test]
fn manifest_over_its_cap() {
    let d = tempfile::tempdir().unwrap();
    write_netlist(d.path());
    // A sparse file: no data is written.
    let f = OpenOptions::new()
        .write(true)
        .open(d.path().join(NETLIST_FILE))
        .unwrap();
    f.set_len(MANIFEST_CAP + 1).unwrap();
    fails(Netlist::open(d.path()), "BND0001", &["more than the cap"]);
}

#[test]
fn other_version() {
    let d = tempfile::tempdir().unwrap();
    write_netlist(d.path());
    edit_json(&d.path().join(NETLIST_FILE), |v| v["version"] = json!(2));
    fails(
        Netlist::open(d.path()),
        "BND0002",
        &["sc.place.netlist v2", "expected sc.place.netlist v1"],
    );
}

#[test]
fn required_column_missing() {
    let d = tempfile::tempdir().unwrap();
    write_netlist(d.path());
    edit_json(&d.path().join(NETLIST_FILE), |v| {
        v["columns"].as_object_mut().unwrap().remove("pin_dy");
    });
    fails(Netlist::open(d.path()), "BND0003", &["`pin_dy`"]);
}

#[test]
fn writer_without_a_required_column() {
    let d = tempfile::tempdir().unwrap();
    let w = NetlistWriter::create(d.path(), 1000).unwrap();
    w.column_all("node_w", &[1i32]).unwrap();
    fails(w.finish(Vec::new()), "BND0003", &["`node_h`"]);
}

#[test]
fn name_columns_come_together() {
    let e = tempfile::tempdir().unwrap();
    let n = net();
    let w = NetlistWriter::create(e.path(), 1000).unwrap();
    for (k, v) in [
        ("node_w", &n.node_w),
        ("node_h", &n.node_h),
        ("pin_dx", &n.pin_dx),
        ("pin_dy", &n.pin_dy),
    ] {
        w.column_all(k, v).unwrap();
    }
    w.column_all("node_kind", &n.node_kind).unwrap();
    w.column_all("node_cluster", &n.node_cluster).unwrap();
    w.column_all("net_start", &n.net_start).unwrap();
    w.column_all("pin_node", &n.pin_node).unwrap();
    w.column_all("node_name_start", &[0u64, 0, 0, 0]).unwrap();
    fails(
        w.finish(Vec::new()),
        "BND0003",
        &["`node_name_start` and `node_name_bytes` come together"],
    );
}

#[test]
fn length_differs_from_counts() {
    let d = tempfile::tempdir().unwrap();
    write_netlist(d.path());
    edit_json(&d.path().join(NETLIST_FILE), |v| {
        v["counts"]["pins"] = json!(4)
    });
    fails(
        Netlist::open(d.path()),
        "BND0004",
        &["column `pin_node`", "manifest length 5", "give 4"],
    );
}

#[test]
fn hash_differs() {
    let d = tempfile::tempdir().unwrap();
    write_netlist(d.path());
    let p = d.path().join("pin_dx.bin");
    let mut b = std::fs::read(&p).unwrap();
    b[0] ^= 1;
    std::fs::write(&p, b).unwrap();
    fails(
        Netlist::open(d.path()),
        "BND0005",
        &["column `pin_dx`", "manifest hash"],
    );
}

#[test]
fn dtype_differs() {
    let d = tempfile::tempdir().unwrap();
    write_netlist(d.path());
    edit_json(&d.path().join(NETLIST_FILE), |v| {
        v["columns"]["node_w"]["dtype"] = json!("u32")
    });
    fails(
        Netlist::open(d.path()),
        "BND0006",
        &["column `node_w` is u32, expected i32"],
    );
}

#[test]
fn column_file_missing() {
    let d = tempfile::tempdir().unwrap();
    write_netlist(d.path());
    std::fs::remove_file(d.path().join("net_start.bin")).unwrap();
    fails(
        Netlist::open(d.path()),
        "BND0007",
        &["cannot stat", "net_start.bin"],
    );
}

#[test]
fn column_file_name_leaves_the_part() {
    let d = tempfile::tempdir().unwrap();
    write_netlist(d.path());
    edit_json(&d.path().join(NETLIST_FILE), |v| {
        v["columns"]["node_h"]["file"] = json!("../node_h.bin")
    });
    fails(
        Netlist::open(d.path()),
        "BND0008",
        &["`../node_h.bin` is not a plain file name"],
    );
}

#[test]
fn writer_refuses_a_column_name_with_a_path() {
    let d = tempfile::tempdir().unwrap();
    let w = NetlistWriter::create(d.path(), 1000).unwrap();
    fails(w.column::<i32>("a/b", 1), "BND0008", &["`a/b`"]);
}

#[test]
fn node_count_past_u32() {
    let d = tempfile::tempdir().unwrap();
    write_netlist(d.path());
    edit_json(&d.path().join(NETLIST_FILE), |v| {
        v["counts"]["nodes"] = json!(u64::from(u32::MAX) + 1)
    });
    fails(
        NetlistHeader::read(d.path()),
        "BND0009",
        &["4294967296 nodes"],
    );
}

#[test]
fn net_count_leaves_no_room_for_its_csr() {
    let d = tempfile::tempdir().unwrap();
    write_netlist(d.path());
    edit_json(&d.path().join(NETLIST_FILE), |v| {
        v["counts"]["nets"] = json!(u64::MAX)
    });
    fails(NetlistHeader::read(d.path()), "BND0009", &["CSR"]);
}

#[test]
fn values_out_of_range() {
    type Bad = fn(&mut crate::fixture::Net);
    let cases: [(Bad, &[&str]); 5] = [
        (|n| n.pin_node[3] = 3, &["pin 3: node 3 past the 3 nodes"]),
        (
            |n| n.net_start[1] = 6,
            &["`net_start`: entry 2 decreases (6 then 5)"],
        ),
        (
            |n| n.net_start[2] = 4,
            &["`net_start` runs from Some(0) to Some(4)", "from 0 to 5"],
        ),
        (|n| n.node_kind[1] = 3, &["node 1: kind 3"]),
        (
            |n| n.node_cluster[0] = 2,
            &["node 0: cluster 2 out of range"],
        ),
    ];
    for (bad, parts) in cases {
        let d = tempfile::tempdir().unwrap();
        let mut n = net();
        bad(&mut n);
        write_netlist_with(d.path(), &n, |_| {});
        fails(Netlist::open(d.path()), "BND0010", parts);
    }
}

#[test]
fn unknown_column() {
    let d = tempfile::tempdir().unwrap();
    write_netlist(d.path());
    edit_json(&d.path().join(NETLIST_FILE), |v| {
        let e = v["columns"]["pin_dx"].clone();
        v["columns"]["pin_dz"] = e;
    });
    fails(
        Netlist::open(d.path()),
        "BND0012",
        &["`pin_dz` is not a column of this format"],
    );
}

#[test]
fn file_shorter_than_its_manifest() {
    let d = tempfile::tempdir().unwrap();
    write_netlist(d.path());
    let f = OpenOptions::new()
        .write(true)
        .open(d.path().join("node_h.bin"))
        .unwrap();
    f.set_len(8).unwrap();
    fails(
        Netlist::open(d.path()),
        "BND0013",
        &["column `node_h`", "has 8 bytes", "3 values of 4 bytes"],
    );
}

#[test]
fn writer_counts_its_values() {
    let d = tempfile::tempdir().unwrap();
    let w = NetlistWriter::create(d.path(), 1000).unwrap();
    let mut c = w.column::<i32>("node_w", 2).unwrap();
    c.extend(&[1, 2]).unwrap();
    fails(c.push(3), "BND0014", &["more than the declared 2 values"]);
    let mut c = w.column::<i32>("node_h", 2).unwrap();
    c.push(1).unwrap();
    fails(c.finish(), "BND0014", &["1 values written, 2 declared"]);
    assert!(!d.path().join("node_h.bin").exists());
    assert!(!d.path().join("node_h.bin.part").exists());
}

#[test]
fn manifest_values_out_of_range() {
    let d = tempfile::tempdir().unwrap();
    write_netlist(d.path());
    edit_json(&d.path().join(NETLIST_FILE), |v| v["dbu_per_um"] = json!(0));
    fails(
        NetlistHeader::read(d.path()),
        "BND0015",
        &["dbu_per_um is 0"],
    );
    write_netlist(d.path());
    edit_json(&d.path().join(NETLIST_FILE), |v| {
        v["counts"]["clusters"] = json!(3)
    });
    fails(
        NetlistHeader::read(d.path()),
        "BND0015",
        &["counts.clusters 3", "2 listed clusters"],
    );
    write_netlist(d.path());
    edit_json(&d.path().join(NETLIST_FILE), |v| {
        v["columns"]["node_w"]["blake3"] = json!("ABC")
    });
    fails(
        Netlist::open(d.path()),
        "BND0015",
        &["column `node_w`", "`ABC` is not a blake3 hash"],
    );
    fails(
        NetlistWriter::create(d.path(), 0),
        "BND0015",
        &["dbu_per_um is 0"],
    );
}

/// The diagnostic of a part with two bad columns is the same at any thread count.
#[test]
fn first_error_at_any_thread_count() {
    let d = tempfile::tempdir().unwrap();
    let mut n = net();
    n.pin_node[4] = 9;
    n.node_kind[2] = 7;
    write_netlist_with(d.path(), &n, |_| {});
    let p = d.path().join("pin_dy.bin");
    let mut b = std::fs::read(&p).unwrap();
    b[0] ^= 1;
    std::fs::write(&p, b).unwrap();
    let mut seen = Vec::new();
    for threads in [1, 2, 4, 8] {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .unwrap();
        let r = pool.install(|| Netlist::open(d.path()));
        let Err(e) = r else {
            panic!("opened a bad part")
        };
        seen.push((e.code().as_str().to_owned(), e.message.clone()));
    }
    // The node columns come first, so the bad kind wins over the bad hash of `pin_dy`.
    assert_eq!(seen[0].0, "BND0010");
    assert!(seen[0].1.contains("node 2: kind 7"), "{}", seen[0].1);
    assert!(seen.iter().all(|s| *s == seen[0]), "{seen:?}");
}

#[test]
fn sizes_and_weights_are_checked() {
    let d = tempfile::tempdir().unwrap();
    let mut n = net();
    n.node_h[1] = -1;
    write_netlist_with(d.path(), &n, |_| {});
    fails(
        Netlist::open(d.path()),
        "BND0010",
        &["node 1: size 200 x -1 is negative"],
    );
    for w in [f32::NAN, -1.0] {
        write_netlist_with(d.path(), &net(), |wr| {
            wr.column_all("net_weight", &[1.0f32, w]).unwrap();
        });
        fails(
            Netlist::open(d.path()),
            "BND0010",
            &["net 1: weight is not a number of 0 or more"],
        );
    }
}

#[test]
fn a_column_that_is_not_a_regular_file_is_refused_before_open() {
    let d = tempfile::tempdir().unwrap();
    write_netlist(d.path());
    let p = d.path().join("node_w.bin");
    std::fs::remove_file(&p).unwrap();
    std::fs::create_dir(&p).unwrap();
    fails(
        Netlist::open(d.path()),
        "BND0017",
        &["node_w.bin is not a regular file"],
    );
    std::fs::remove_dir(&p).unwrap();
    let st = std::process::Command::new("mkfifo")
        .arg(&p)
        .status()
        .unwrap();
    assert!(st.success());
    // Opening a pipe for reading would wait for a writer: the check comes first.
    fails(
        Netlist::open(d.path()),
        "BND0017",
        &["node_w.bin is not a regular file"],
    );
}

#[test]
fn a_dropped_writer_leaves_no_part_file() {
    let d = tempfile::tempdir().unwrap();
    let w = NetlistWriter::create(d.path(), 1000).unwrap();
    let mut c = w.column::<i32>("node_w", 4).unwrap();
    c.extend(&[1, 2]).unwrap();
    assert!(d.path().join("node_w.bin.part").exists());
    drop(c);
    assert!(!d.path().join("node_w.bin.part").exists());
    assert!(!d.path().join("node_w.bin").exists());
}
