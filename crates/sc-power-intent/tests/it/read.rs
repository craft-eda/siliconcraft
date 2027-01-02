//! `read_upf`: the record, the refusal of a second read, the folders of the files.

use std::sync::Arc;

use sc_power_intent::{Counts, FolderFiles, POWER_INTENT, PowerIntent, read_upf};

use crate::common::{upf, world};

const TWO: &str = "
upf_version 3.1
create_power_domain PD_TOP -elements {.} -exclude_elements {m0}
create_power_domain PD_M -elements {m0}
create_supply_port VDD -domain PD_TOP -direction in
create_supply_port VSS -domain PD_TOP -direction in
create_supply_net VDD
create_supply_net VSS
connect_supply_net VDD -ports VDD
connect_supply_net VSS -ports VSS
";

#[test]
fn the_read_makes_the_record_and_counts_it() {
    let db = world();
    let (_dir, f) = upf(TWO);
    let snap = db.snapshot();
    let (rec, notes) = read_upf(&snap.design, std::slice::from_ref(&f)).unwrap();
    let c = Counts::of(&rec.intent, &notes);
    assert_eq!((c.domains, c.supply_ports, c.supply_nets), (2, 2, 2));
    assert_eq!(rec.intent.top_module, "top");
    assert_eq!(rec.intent.files.len(), 1);
    assert_eq!(rec.intent.files[0].display().to_string(), f);
    // The implicit supply ports of the cells the design uses.
    let cells: Vec<&str> = rec
        .intent
        .implicit_supply
        .iter()
        .map(|c| c.cell.as_ref())
        .collect();
    assert_eq!(cells, ["macro1", "nand2"]);
}

#[test]
fn a_second_read_upf_is_refused() {
    let mut db = world();
    let (_dir, f) = upf(TWO);
    let (rec, _) = read_upf(&db.snapshot().design, std::slice::from_ref(&f)).unwrap();
    let mut t = db.begin();
    t.set_extension(Arc::new(rec)).unwrap();
    let _ = t.commit("io.read_upf");
    assert!(PowerIntent::of(&db.snapshot().design).is_some());
    let e = read_upf(&db.snapshot().design, std::slice::from_ref(&f)).unwrap_err();
    assert_eq!(e.len(), 1);
    assert_eq!(e[0].code().as_str(), "PWI0001");
    assert_eq!(
        e[0].message,
        format!(
            "the design has a power intent record already (read from {f}); read all the UPF files in one `io.read_upf`"
        )
    );
    assert_eq!(POWER_INTENT.name, "power_intent");
}

#[test]
fn a_file_below_the_folder_of_the_first_file_is_read_and_one_outside_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("sub")).unwrap();
    std::fs::create_dir(dir.path().join("a")).unwrap();
    std::fs::write(
        dir.path().join("a/part.upf"),
        "create_power_domain PD_A -elements {b0}\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("outside.upf"),
        "create_power_domain PD_O -elements {b0}\n",
    )
    .unwrap();
    let main = |load: &str| {
        let p = dir.path().join("a/main.upf");
        std::fs::write(&p, format!("upf_version 3.1\nload_upf {load}\n")).unwrap();
        p.display().to_string()
    };
    let db = world();
    let snap = db.snapshot();
    let (rec, _) = read_upf(&snap.design, &[main("part.upf")]).unwrap();
    assert_eq!(rec.intent.files.len(), 2);
    assert_eq!(rec.intent.domains.len(), 1);
    let e = read_upf(&snap.design, &[main("../outside.upf")]).unwrap_err();
    let d = e.iter().find(|d| d.code().as_str() == "UPF0013").unwrap();
    assert!(
        d.message
            .contains("is outside the folders that may hold UPF files"),
        "{}",
        d.message
    );
    assert!(
        d.message
            .contains("is not below the folder of a file named on the command line"),
        "{}",
        d.message
    );
    // A path that climbs out and comes back in is the same file: fine.
    let (rec, _) = read_upf(&snap.design, &[main("../a/part.upf")]).unwrap();
    assert_eq!(rec.intent.files.len(), 2);
    let e = read_upf(&snap.design, &[main("missing.upf")]).unwrap_err();
    assert!(e.iter().any(|d| d.code().as_str() == "UPF0014"), "{e:#?}");
}

#[test]
fn a_failed_read_gives_no_record() {
    let db = world();
    let (_dir, f) = upf("bogus_command PD\n");
    let e = read_upf(&db.snapshot().design, &[f]).unwrap_err();
    assert_eq!(e[0].code().as_str(), "UPF0001");
}

#[test]
fn a_design_without_a_library_or_top_cannot_be_read() {
    let db = craft_db::Db::new();
    let (_dir, f) = upf("upf_version 3.1\n");
    let e = read_upf(&db.snapshot().design, &[f]).unwrap_err();
    assert_eq!(e[0].code().as_str(), "PWI0003");
}

fn codes(e: &[craft_api::diag::Diagnostic]) -> Vec<&str> {
    e.iter().map(|d| d.code().as_str()).collect()
}

#[test]
fn a_pipe_is_refused_before_it_is_opened() {
    let dir = tempfile::tempdir().unwrap();
    let fifo = dir.path().join("pipe.upf");
    let made = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap();
    assert!(made.success());
    let db = world();
    // No writer ever opens the pipe: reading it would block for ever.
    let e = read_upf(&db.snapshot().design, &[fifo.display().to_string()]).unwrap_err();
    assert_eq!(codes(&e), ["PWI0010", "UPF0015"], "{e:#?}");
    assert_eq!(
        e[0].message,
        format!("{} is not a regular file", fifo.display())
    );
}

#[test]
fn a_file_past_the_limit_is_cut_at_the_limit() {
    use sc_upf::Files as _;
    let (_dir, f) = upf("upf_version 3.1\n");
    // The file has 16 bytes.
    let mut files = FolderFiles::with_limits(16, 100);
    files.open(None, &f).unwrap();
    let mut files = FolderFiles::with_limits(15, 100);
    let problems = files.problems();
    assert!(files.open(None, &f).is_err());
    let p = problems.lock().unwrap();
    assert_eq!(p.len(), 1);
    assert_eq!(p[0].code().as_str(), "PWI0011");
    assert_eq!(
        p[0].message,
        format!("{f} is larger than the limit of 15 bytes")
    );
}

#[test]
fn files_past_the_total_limit_are_refused() {
    use sc_upf::Files as _;
    let (_dir, f) = upf("upf_version 3.1\n");
    // Two reads of 16 bytes pass a total of 20.
    let mut files = FolderFiles::with_limits(100, 20);
    let problems = files.problems();
    files.open(None, &f).unwrap();
    assert!(files.open(None, &f).is_err());
    let p = problems.lock().unwrap();
    assert_eq!(codes(&p), ["PWI0012"]);
    assert_eq!(
        p[0].message,
        format!("{f} takes the UPF files past the limit of 20 bytes together")
    );
}
