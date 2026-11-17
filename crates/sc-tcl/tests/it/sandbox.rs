//! The sandbox: host services are refused with `APP1318`; `source` reads only the allowed
//! folders.

use sc_app::script::ScriptLimits;
use sc_app::session::CancelHandle;
use sc_tcl::TclLimits;

use crate::{registry, run_file, run_tcl};

#[test]
fn open_exec_clock_and_time_are_app1318() {
    let dir = tempfile::tempdir().unwrap();
    let r = run_tcl(
        registry(&CancelHandle::default()),
        dir.path(),
        "r",
        "\
foreach c {open exec clock time exit} {
    catch {$c x} m o
    print \"$c [dict get $o -errorcode]: $m\"
}
puts stdout {to the log}
catch {puts stdchan x} m o
print [dict get $o -errorcode]
print [info exists env]
",
    );
    assert_eq!(r.report.error, None);
    let printed = r.printed();
    for (line, c) in printed
        .iter()
        .zip(["open", "exec", "clock", "time", "exit"])
    {
        assert_eq!(
            *line,
            format!("{c} SC APP1318 {{}}: the Tcl command `{c}` is not supported in flow scripts")
        );
    }
    assert_eq!(printed[5], "to the log");
    assert_eq!(printed[6], "SC APP1318 {}");
    // No environment import.
    assert_eq!(printed[7], "0");
}

#[test]
fn an_uncaught_host_service_ends_the_script_with_app1318() {
    let dir = tempfile::tempdir().unwrap();
    let r = run_tcl(
        registry(&CancelHandle::default()),
        dir.path(),
        "r",
        "set f [open /etc/passwd]\n",
    );
    assert_eq!(r.code(), Some("APP1318"));
    assert!(r.events().contains("APP1318"));
}

#[test]
fn source_reads_only_the_allowed_folders_relative_to_the_sourcing_file() {
    let dir = tempfile::tempdir().unwrap();
    let flow = dir.path().join("flow");
    std::fs::create_dir_all(flow.join("lib")).unwrap();
    std::fs::write(
        flow.join("lib/a.tcl"),
        "source b.tcl\nproc grow {} { t.grow -n 1 }\n",
    )
    .unwrap();
    std::fs::write(flow.join("lib/b.tcl"), "set from_b 1\n").unwrap();
    std::fs::write(dir.path().join("outside.tcl"), "set x 1\n").unwrap();
    let file = flow.join("flow.tcl");
    std::fs::write(
        &file,
        "\
source lib/a.tcl
grow
print \"b $from_b\"
catch {source ../outside.tcl} m o
print [lrange [dict get $o -errorcode] 0 1]
source ../outside.tcl
",
    )
    .unwrap();
    let r = run_file(
        registry(&CancelHandle::default()),
        &file,
        &dir.path().join("r"),
        ScriptLimits::default(),
        TclLimits::default(),
        CancelHandle::default(),
    );
    assert_eq!(r.printed(), ["b 1", "SC APP1311"]);
    assert_eq!(r.steps(), ["grow.t.grow"]);
    assert_eq!(r.code(), Some("APP1311"));
    let rec: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.path().join("r/script.json")).unwrap())
            .unwrap();
    let sourced: Vec<&str> = rec["sourced"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap())
        .collect();
    assert_eq!(sourced, ["lib/a.tcl", "b.tcl"]);
}

#[test]
fn a_lower_recursion_limit_is_app1319() {
    let dir = tempfile::tempdir().unwrap();
    let file = crate::script(
        dir.path(),
        "proc f {n} { if {$n > 0} { f [expr {$n - 1}] } }\nf 10\nprint ok\nf 100\n",
    );
    let r = run_file(
        registry(&CancelHandle::default()),
        &file,
        &dir.path().join("r"),
        ScriptLimits::default(),
        TclLimits { max_depth: 50 },
        CancelHandle::default(),
    );
    assert_eq!(r.printed(), ["ok"]);
    assert_eq!(r.code(), Some("APP1319"));
    assert!(
        r.report
            .error
            .unwrap()
            .diagnostic()
            .message
            .contains("deeper than 50")
    );
}
