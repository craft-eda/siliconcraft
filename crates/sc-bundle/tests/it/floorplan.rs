//! The floorplan part.

use craft_core::geom::Orient;
use sc_bundle::{
    BlockKind, FLOORPLAN_FILE, Floorplan, FloorplanWriter, Netlist, ORIENT_CODES, Routing,
    orient_code, orient_of_code,
};
use serde_json::json;

use crate::fixture::{
    edit_json, fails, fp, header, net, write_floorplan_with, write_netlist, write_netlist_with,
};

#[test]
fn orientation_codes_are_the_format() {
    // The codes are the on-disk encoding of `node_orient`: changing one is a format change.
    let want = [
        (Orient::N, 0),
        (Orient::FN, 1),
        (Orient::FS, 2),
        (Orient::S, 3),
        (Orient::W, 4),
        (Orient::FW, 5),
        (Orient::E, 6),
        (Orient::FE, 7),
    ];
    for (o, c) in want {
        assert_eq!(orient_code(o), c, "{o:?}");
        assert_eq!(orient_of_code(c), Some(o));
        assert_eq!(ORIENT_CODES[usize::from(c)], o);
    }
    assert_eq!(orient_of_code(8), None);
}

#[test]
fn round_trip() {
    let d = tempfile::tempdir().unwrap();
    let (nd, fd) = (d.path().join("n"), d.path().join("f"));
    let nh = write_netlist(&nd);
    let f0 = fp();
    let fh = write_floorplan_with(&fd, nh, &f0, |w| {
        w.column_all("pin_fix_index", &[1u64, 4]).unwrap();
        w.column_all("pin_fix_dx", &[150i32, 50]).unwrap();
        w.column_all("pin_fix_dy", &[40i32, 60]).unwrap();
        w.column_all("blockage_box", &[0i32, 900, 100, 1000])
            .unwrap();
        w.column_all("blockage_cap", &[0.0f32]).unwrap();
        w.column_all("node_anchor", &[0u8, 1, 0]).unwrap();
    });
    let f = Floorplan::open(&fd).unwrap();
    let n = Netlist::open(&nd).unwrap();
    f.check_netlist(&n).unwrap();
    assert_eq!(f.manifest_hash(), fh);
    assert_eq!(f.netlist_hash(), nh);
    assert_eq!(f.header(), &header());
    assert_eq!(f.blocks()[1].orient, Orient::FS);
    assert_eq!(f.blocks()[1].kind, BlockKind::Soft);
    assert_eq!(
        f.blocks()[0].routing,
        Some(Routing::Feedthrough { h: 1.5, v: 2.0 })
    );
    assert_eq!(f.node_x(), f0.node_x);
    assert_eq!(f.node_orient(), f0.node_orient);
    assert_eq!(f.box_set(0), &[0, 0, 1000, 1000]);
    assert_eq!(f.box_set(2), &[500, 0, 900, 200, 500, 200, 700, 400]);
    assert_eq!(f.box_set(3), &[] as &[i32]);
    assert_eq!(f.pin_fix_index(), &[1, 4]);
    assert_eq!(f.blockage_cap(), &[0.0]);
    assert_eq!(f.node_anchor(), &[0, 1, 0]);
    let info = Floorplan::read_info(&fd).unwrap();
    assert_eq!((info.hash, info.netlist, info.nodes), (fh, nh, 3));
    assert_eq!(info.columns, *f.columns());
    let x = &info.columns["node_x"];
    assert_eq!((x.dtype.as_str(), x.len), ("i32", 3));
    // The block orientation is written by its name.
    let text = std::fs::read_to_string(fd.join(FLOORPLAN_FILE)).unwrap();
    assert!(text.contains("\"orient\": \"FS\""), "{text}");
}

#[test]
fn every_set_one_box_without_box_set_start() {
    let d = tempfile::tempdir().unwrap();
    let nh = write_netlist(&d.path().join("n"));
    let fd = d.path().join("f");
    let w = FloorplanWriter::create(&fd, nh, header()).unwrap();
    let f0 = fp();
    w.column_all("node_x", &f0.node_x).unwrap();
    w.column_all("node_y", &f0.node_y).unwrap();
    w.column_all("node_fixed", &f0.node_fixed).unwrap();
    w.column_all("node_orient", &f0.node_orient).unwrap();
    w.column_all("node_box", &[1u32, 3, 0]).unwrap();
    w.column_all("box", &f0.r#box).unwrap();
    w.column_all("node_block", &f0.node_block).unwrap();
    w.finish().unwrap();
    let f = Floorplan::open(&fd).unwrap();
    assert_eq!(f.box_set(3), &[500, 200, 700, 400]);
    assert_eq!(f.box_set(4), &[] as &[i32]);
}

#[test]
fn values_out_of_range() {
    type Bad = fn(&mut crate::fixture::Fp);
    let cases: [(Bad, &[&str]); 6] = [
        (
            |f| f.node_orient[2] = 8,
            &["node 2: orientation code 8 above 7"],
        ),
        (|f| f.node_fixed[0] = 2, &["node 0: fixed flag 2 above 1"]),
        (
            |f| f.node_box[1] = 3,
            &["node 1: box set 3 past the 3 sets"],
        ),
        (|f| f.node_block[0] = 2, &["node 0: block 2 out of range"]),
        (
            |f| f.box_set_start = vec![0, 2, 3, 4],
            &["box set 0 (the die) is one box"],
        ),
        (|f| f.box_set_start = vec![0, 1, 1, 4], &["no empty set"]),
    ];
    for (bad, parts) in cases {
        let d = tempfile::tempdir().unwrap();
        let nh = write_netlist(&d.path().join("n"));
        let mut f = fp();
        bad(&mut f);
        write_floorplan_with(&d.path().join("f"), nh, &f, |_| {});
        fails(Floorplan::open(&d.path().join("f")), "BND0010", parts);
    }
}

#[test]
fn anchor_and_pin_fix_values() {
    let d = tempfile::tempdir().unwrap();
    let nh = write_netlist(&d.path().join("n"));
    let fd = d.path().join("f");
    write_floorplan_with(&fd, nh, &fp(), |w| {
        w.column_all("node_anchor", &[0u8, 2, 0]).unwrap();
    });
    fails(
        Floorplan::open(&fd),
        "BND0010",
        &["node 1: anchor 2 above 1"],
    );
    write_floorplan_with(&fd, nh, &fp(), |w| {
        w.column_all("pin_fix_index", &[4u64, 4]).unwrap();
        w.column_all("pin_fix_dx", &[0i32, 0]).unwrap();
        w.column_all("pin_fix_dy", &[0i32, 0]).unwrap();
    });
    fails(
        Floorplan::open(&fd),
        "BND0010",
        &["`pin_fix_index` does not increase at entry 1"],
    );
    write_floorplan_with(&fd, nh, &fp(), |w| {
        w.column_all("pin_fix_index", &[5u64]).unwrap();
        w.column_all("pin_fix_dx", &[0i32]).unwrap();
        w.column_all("pin_fix_dy", &[0i32]).unwrap();
    });
    let f = Floorplan::open(&fd).unwrap();
    let n = Netlist::open(&d.path().join("n")).unwrap();
    fails(
        f.check_netlist(&n),
        "BND0010",
        &["`pin_fix_index` 5 past the 5 pins"],
    );
}

#[test]
fn companions_come_together() {
    let d = tempfile::tempdir().unwrap();
    let nh = write_netlist(&d.path().join("n"));
    let fd = d.path().join("f");
    let w = FloorplanWriter::create(&fd, nh, header()).unwrap();
    w.column_all("blockage_cap", &[0.5f32]).unwrap();
    let f0 = fp();
    for (k, v) in [
        ("node_x", &f0.node_x),
        ("node_y", &f0.node_y),
        ("box", &f0.r#box),
        ("node_block", &f0.node_block),
    ] {
        w.column_all(k, v).unwrap();
    }
    w.column_all("node_fixed", &f0.node_fixed).unwrap();
    w.column_all("node_orient", &f0.node_orient).unwrap();
    w.column_all("node_box", &f0.node_box).unwrap();
    fails(
        w.finish(),
        "BND0003",
        &["`blockage_box` and `blockage_cap` come together"],
    );
}

#[test]
fn box_column_not_a_multiple_of_4() {
    let d = tempfile::tempdir().unwrap();
    let nh = write_netlist(&d.path().join("n"));
    let mut f = fp();
    f.r#box.push(1);
    let fd = d.path().join("f");
    let w = FloorplanWriter::create(&fd, nh, header()).unwrap();
    for (k, v) in [
        ("node_x", &f.node_x),
        ("node_y", &f.node_y),
        ("box", &f.r#box),
        ("node_block", &f.node_block),
    ] {
        w.column_all(k, v).unwrap();
    }
    w.column_all("node_fixed", &f.node_fixed).unwrap();
    w.column_all("node_orient", &f.node_orient).unwrap();
    w.column_all("node_box", &f.node_box).unwrap();
    fails(
        w.finish(),
        "BND0004",
        &["column `box` has 17 values, not a multiple of 4"],
    );
}

#[test]
fn another_netlist() {
    let d = tempfile::tempdir().unwrap();
    let nh = write_netlist(&d.path().join("n"));
    let mut other = net();
    other.node_w[0] = 11;
    write_netlist_with(&d.path().join("m"), &other, |_| {});
    write_floorplan_with(&d.path().join("f"), nh, &fp(), |_| {});
    let f = Floorplan::open(&d.path().join("f")).unwrap();
    let m = Netlist::open(&d.path().join("m")).unwrap();
    fails(f.check_netlist(&m), "BND0011", &["floorplan names netlist"]);
}

#[test]
fn block_table_and_hash_values() {
    let d = tempfile::tempdir().unwrap();
    let nh = write_netlist(&d.path().join("n"));
    let fd = d.path().join("f");
    write_floorplan_with(&fd, nh, &fp(), |_| {});
    edit_json(&fd.join(FLOORPLAN_FILE), |v| {
        v["blocks"][1]["parent"] = json!(5)
    });
    fails(
        Floorplan::read_info(&fd),
        "BND0015",
        &["block 1: id 1 or parent Some(5)"],
    );
    write_floorplan_with(&fd, nh, &fp(), |_| {});
    edit_json(&fd.join(FLOORPLAN_FILE), |v| v["netlist"] = json!("00"));
    fails(
        Floorplan::open(&fd),
        "BND0015",
        &["floorplan.netlist", "`00`"],
    );
    write_floorplan_with(&fd, nh, &fp(), |_| {});
    edit_json(&fd.join(FLOORPLAN_FILE), |v| {
        v["blocks"][0]["orient"] = json!("R90")
    });
    fails(Floorplan::open(&fd), "BND0001", &["R90"]);
}

/// A parent out of the table on a block after the one whose chain is walked is the code, not a
/// panic; a long parent chain is checked in work linear in the table.
#[test]
fn parents_are_checked_before_the_walk() {
    const N: usize = 50_000;
    let d = tempfile::tempdir().unwrap();
    let nh = write_netlist(&d.path().join("n"));
    let fd = d.path().join("f");
    write_floorplan_with(&fd, nh, &fp(), |_| {});
    edit_json(&fd.join(FLOORPLAN_FILE), |v| {
        v["blocks"][0]["parent"] = json!(1);
        v["blocks"][1]["parent"] = json!(5);
    });
    fails(
        Floorplan::read_info(&fd),
        "BND0015",
        &["block 1: id 1 or parent Some(5)"],
    );
    fails(Floorplan::open(&fd), "BND0015", &["block 1"]);
    // A chain of 50000 blocks, each the child of the one before, ending in a cycle at its far
    // end: block 0 is the first whose parents form one.
    write_floorplan_with(&fd, nh, &fp(), |_| {});
    edit_json(&fd.join(FLOORPLAN_FILE), |v| {
        let proto = v["blocks"][1].clone();
        let mut blocks = Vec::with_capacity(N);
        for i in 0..N {
            let mut b = proto.clone();
            b["id"] = json!(i);
            b["parent"] = json!(i + 1);
            blocks.push(b);
        }
        blocks[N - 1]["parent"] = json!(N - 2);
        v["blocks"] = json!(blocks);
    });
    fails(
        Floorplan::read_info(&fd),
        "BND0015",
        &["block 0: its parents form a cycle"],
    );
}

#[test]
fn nullable_fields_are_required() {
    for (field, block) in [
        ("rows", None),
        ("parent", Some(0)),
        ("master", Some(1)),
        ("density_cap", Some(0)),
        ("routing", Some(1)),
    ] {
        let d = tempfile::tempdir().unwrap();
        let nh = write_netlist(&d.path().join("n"));
        let fd = d.path().join("f");
        write_floorplan_with(&fd, nh, &fp(), |_| {});
        edit_json(&fd.join(FLOORPLAN_FILE), |v| match block {
            None => {
                v.as_object_mut().unwrap().remove(field);
            }
            Some(b) => {
                v["blocks"][b].as_object_mut().unwrap().remove(field);
            }
        });
        fails(
            Floorplan::read_info(&fd),
            "BND0001",
            &[&format!("missing field `{field}`")],
        );
    }
}

#[test]
fn header_values_out_of_range() {
    type Edit = fn(&mut serde_json::Value);
    let cases: [(Edit, &[&str]); 8] = [
        (
            |v| v["blocks"][0]["parent"] = json!(0),
            &["block 0: its parents form a cycle"],
        ),
        (
            |v| {
                v["blocks"][0]["parent"] = json!(1);
                v["blocks"][1]["parent"] = json!(0);
            },
            &["its parents form a cycle"],
        ),
        (
            |v| v["blocks"][0]["boxes"][0] = json!([400, 0, 0, 400]),
            &["block 0: box [400, 0, 0, 400]"],
        ),
        (
            |v| v["blocks"][1]["density_cap"] = json!(1.5),
            &["block 1: density_cap"],
        ),
        (
            |v| v["blocks"][0]["routing"] = json!({"policy": "over", "h": -1.0, "v": 1.0}),
            &["block 0: routing capacity h -1"],
        ),
        (
            |v| v["die"] = json!([0, 0, 0, 1000]),
            &["die [0, 0, 0, 1000] has no area"],
        ),
        (
            |v| v["rows"]["site"] = json!(0),
            &["rows: height 20 and site 0"],
        ),
        (|v| v["rows"]["height"] = json!(-2), &["rows: height -2"]),
    ];
    for (edit, parts) in cases {
        let d = tempfile::tempdir().unwrap();
        let nh = write_netlist(&d.path().join("n"));
        let fd = d.path().join("f");
        write_floorplan_with(&fd, nh, &fp(), |_| {});
        edit_json(&fd.join(FLOORPLAN_FILE), edit);
        fails(Floorplan::read_info(&fd), "BND0015", parts);
    }
}

#[test]
fn box_columns_and_caps_are_checked() {
    let d = tempfile::tempdir().unwrap();
    let nh = write_netlist(&d.path().join("n"));
    let fd = d.path().join("f");
    let mut f = fp();
    f.r#box[4..8].copy_from_slice(&[400, 0, 0, 400]);
    write_floorplan_with(&fd, nh, &f, |_| {});
    fails(
        Floorplan::open(&fd),
        "BND0010",
        &["column `box`: box 1 [400, 0, 0, 400]"],
    );
    for (cap, b) in [
        (f32::NAN, [0, 0, 1, 1]),
        (1.5, [0, 0, 1, 1]),
        (0.5, [5, 5, 1, 1]),
    ] {
        write_floorplan_with(&fd, nh, &fp(), |w| {
            w.column_all("blockage_box", &b).unwrap();
            w.column_all("blockage_cap", &[cap]).unwrap();
        });
        let want = if b[0] == 5 {
            "column `blockage_box`: box 0"
        } else {
            "blockage 0: cap"
        };
        fails(Floorplan::open(&fd), "BND0010", &[want]);
    }
    write_floorplan_with(&fd, nh, &fp(), |w| {
        w.column_all("rows", &[0i32, 20, 100, 0]).unwrap();
    });
    fails(Floorplan::open(&fd), "BND0010", &["column `rows`: box 0"]);
}

#[test]
fn an_empty_box_column_is_a_length_error() {
    let d = tempfile::tempdir().unwrap();
    let nh = write_netlist(&d.path().join("n"));
    let fd = d.path().join("f");
    write_floorplan_with(&fd, nh, &fp(), |_| {});
    std::fs::write(fd.join("box.bin"), b"").unwrap();
    edit_json(&fd.join(FLOORPLAN_FILE), |v| {
        v["columns"]["box"]["len"] = json!(0);
        v["columns"]["box"]["blake3"] = json!(blake3::hash(b"").to_hex().to_string());
        v["columns"]
            .as_object_mut()
            .unwrap()
            .remove("box_set_start");
    });
    fails(
        Floorplan::open(&fd),
        "BND0004",
        &["column `box` is empty; box 0 is the die"],
    );
}
