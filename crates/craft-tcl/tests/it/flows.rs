//! A Tcl script runs the steps of the same TOML flow, and names its steps.

use sc_app::flow::Flow;
use sc_app::run::{Invocation, execute};
use sc_app::session::CancelHandle;

use crate::common::opts;
use crate::{registry, run_tcl};

const FLOW: &str = r#"
[[step]]
path = "grow"
command = "t.grow"
params = { n = 300 }

[[step]]
path = "shuffle"
command = "t.shuffle"
params = { iters = 2 }
"#;

const SCRIPT: &str = "\
set n [t.grow -n 300 -label grow]
t.shuffle -iters [expr {$n / 150}] -label shuffle
";

fn lock_steps(run: &std::path::Path) -> serde_json::Value {
    let text = std::fs::read_to_string(run.join("config.lock")).unwrap();
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    v["steps"].clone()
}

#[test]
fn a_script_gives_the_hashes_and_outputs_of_the_same_toml_flow() {
    let dir = tempfile::tempdir().unwrap();
    let reg = registry(&CancelHandle::default());
    let flow = execute(
        reg.clone(),
        Invocation {
            flow: Flow::parse(FLOW, "flow.toml", &reg).unwrap(),
            opts: opts(),
            run_dir: Some(dir.path().join("toml")),
            input_run: None,
            sarif: None,
            notes: Vec::new(),
        },
    )
    .unwrap();
    assert!(flow.ok);
    let tcl = run_tcl(reg.clone(), dir.path(), "tcl", SCRIPT);
    assert_eq!(tcl.report.error, None);
    assert_eq!(tcl.report.report, flow);
    let lock = lock_steps(&dir.path().join("toml"));
    assert_eq!(lock, lock_steps(&dir.path().join("tcl")));
    assert!(lock["shuffle"]["hash"].is_string(), "{lock}");
    // The run records the front end with the version and the rev of the interpreter.
    let rec: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.path().join("tcl/script.json")).unwrap())
            .unwrap();
    assert_eq!(rec["front_end"]["name"], "tcl");
    assert_eq!(
        rec["front_end"]["version"],
        format!(
            "molt-forked {} rev {}",
            craft_tcl::MOLT_VERSION,
            craft_tcl::MOLT_REV
        )
    );
    // The same script gives the same record again.
    let again = run_tcl(reg, dir.path(), "again", SCRIPT);
    assert_eq!(again.report, tcl.report);
    assert_eq!(again.events(), tcl.events());
}

#[test]
fn the_recorded_version_is_the_one_in_cargo_lock() {
    let manifest = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let lock =
        std::fs::read_to_string(std::path::Path::new(&manifest).join("../../Cargo.lock")).unwrap();
    let entry = lock
        .split("[[package]]")
        .find(|p| p.contains("name = \"molt-forked\""))
        .unwrap();
    assert!(
        entry.contains(&format!("version = \"{}\"", craft_tcl::MOLT_VERSION)),
        "{entry}"
    );
    assert!(
        entry.contains(&format!("rev={}#", craft_tcl::MOLT_REV)),
        "{entry}"
    );
}

#[test]
fn default_and_label_paths_with_a_loop_and_nested_procedures() {
    let dir = tempfile::tempdir().unwrap();
    let r = run_tcl(
        registry(&CancelHandle::default()),
        dir.path(),
        "r",
        "\
t.grow -n 1
t.grow -n 1
t.grow -n 1 -label seed
foreach i {1 2} { t.shuffle -iters 1 -label round }
proc repair {} { t.shuffle -iters 1; inner }
proc inner {} { t.shuffle -iters 1 -label fix }
repair
repair
",
    );
    assert_eq!(r.report.error, None);
    assert_eq!(
        r.steps(),
        [
            "t.grow",
            "t.grow_2",
            "seed",
            "round",
            "round_2",
            "repair.t.shuffle",
            "repair.inner.fix",
            "repair.t.shuffle_2",
            "repair.inner.fix_2",
        ]
    );
}

#[test]
fn a_procedure_name_that_is_no_step_path_segment_is_app1308() {
    let dir = tempfile::tempdir().unwrap();
    let r = run_tcl(
        registry(&CancelHandle::default()),
        dir.path(),
        "r",
        "proc Repair {} { t.grow -n 1 }\nRepair\n",
    );
    assert_eq!(r.code(), Some("APP1308"));
    assert!(
        r.report
            .error
            .unwrap()
            .diagnostic()
            .message
            .contains("`Repair`"),
    );
}
