//! The result part.

use sc_bundle::{Floorplan, Netlist, PlaceResult, RESULT_FILE};
use serde_json::json;

use crate::fixture::{edit_json, fails, fp, write_floorplan_with, write_netlist, write_result};

struct Parts {
    _d: tempfile::TempDir,
    n: std::path::PathBuf,
    f: std::path::PathBuf,
    r: std::path::PathBuf,
}

fn parts(trace: Option<&str>) -> Parts {
    let d = tempfile::tempdir().unwrap();
    let (n, f, r) = (d.path().join("n"), d.path().join("f"), d.path().join("r"));
    let nh = write_netlist(&n);
    let fh = write_floorplan_with(&f, nh, &fp(), |_| {});
    write_result(&r, nh, fh, trace);
    Parts { _d: d, n, f, r }
}

#[test]
fn round_trip() {
    let p = parts(Some("trace.txt"));
    let r = PlaceResult::open(&p.r).unwrap();
    let n = Netlist::open(&p.n).unwrap();
    let f = Floorplan::open(&p.f).unwrap();
    r.check_parts(&n, &f).unwrap();
    assert_eq!(r.pos_x(), &[7, 500, 0]);
    assert_eq!(r.pos_y(), &[8, 0, 500]);
    assert_eq!(r.metrics()["hpwl"], json!(1234));
    assert_eq!(r.trace(), Some("trace.txt"));
    assert_eq!(r.read_file("trace.txt").unwrap(), b"iteration 1\n");
    let info = PlaceResult::read_info(&p.r).unwrap();
    assert_eq!(
        (info.nodes, info.netlist, info.floorplan),
        (3, n.manifest_hash(), f.manifest_hash())
    );
    let names: Vec<&str> = info.columns.keys().map(String::as_str).collect();
    assert_eq!(names, ["pos_x", "pos_y"]);
    assert_eq!(
        (
            info.columns["pos_y"].dtype.as_str(),
            info.columns["pos_y"].len
        ),
        ("i32", 3)
    );
}

#[test]
fn trace_as_its_file_entry() {
    let p = parts(None);
    edit_json(&p.r.join(RESULT_FILE), |v| {
        let e = v["files"]["trace.txt"].clone();
        v["trace"] = e;
    });
    let r = PlaceResult::open(&p.r).unwrap();
    assert_eq!(r.trace(), Some("trace.txt"));
    edit_json(&p.r.join(RESULT_FILE), |v| v["trace"]["bytes"] = json!(1));
    fails(
        PlaceResult::open(&p.r),
        "BND0015",
        &["trace `trace.txt` differs"],
    );
}

#[test]
fn trace_not_a_file() {
    let p = parts(None);
    edit_json(&p.r.join(RESULT_FILE), |v| {
        v["trace"] = json!("missing.txt")
    });
    fails(
        PlaceResult::open(&p.r),
        "BND0015",
        &["trace `missing.txt` is not listed"],
    );
}

#[test]
fn another_floorplan() {
    let p = parts(None);
    let other = parts(None);
    edit_json(&other.f.join("floorplan.json"), |v| {
        v["die"] = json!([0, 0, 2000, 2000])
    });
    let r = PlaceResult::open(&p.r).unwrap();
    let n = Netlist::open(&p.n).unwrap();
    let f = Floorplan::open(&other.f).unwrap();
    fails(
        r.check_parts(&n, &f),
        "BND0011",
        &["result names another netlist or floorplan part"],
    );
}

#[test]
fn extra_files_are_checked() {
    let p = parts(None);
    let r = PlaceResult::open(&p.r).unwrap();
    fails(
        r.read_file("other.txt"),
        "BND0016",
        &["no file `other.txt`"],
    );
    std::fs::write(p.r.join("trace.txt"), b"iteration 2\n").unwrap();
    fails(r.read_file("trace.txt"), "BND0005", &["file `trace.txt`"]);
    std::fs::write(p.r.join("trace.txt"), b"iteration 10\n").unwrap();
    fails(
        r.read_file("trace.txt"),
        "BND0013",
        &["has 13 bytes, the manifest 12"],
    );
}

#[test]
fn file_entry_hash_text() {
    let p = parts(None);
    edit_json(&p.r.join(RESULT_FILE), |v| {
        v["files"]["trace.txt"]["blake3"] = json!("xyz")
    });
    fails(
        PlaceResult::open(&p.r),
        "BND0015",
        &["file `trace.txt`", "`xyz`"],
    );
}

#[test]
fn extra_files_may_not_take_the_names_of_the_part() {
    let d = tempfile::tempdir().unwrap();
    let w = sc_bundle::ResultWriter::create(d.path(), [0; 32], [1; 32]).unwrap();
    for name in ["result.json", "pos_x.bin", "pos_y.bin", "trace.txt.part"] {
        fails(w.put_file(name, b"x"), "BND0018", &[name]);
    }
    w.put_file("trace.txt", b"x").unwrap();
}
