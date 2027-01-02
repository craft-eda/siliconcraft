//! The sandbox: host services are refused with `APP1318`; `source` reads only the allowed
//! folders.

use craft_tcl::TclLimits;
use sc_app::script::ScriptLimits;
use sc_app::session::CancelHandle;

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

#[test]
fn nesting_too_deep_for_the_interpreter_is_app1323_and_catch_sees_it() {
    let dir = tempfile::tempdir().unwrap();
    let r = run_tcl(
        registry(&CancelHandle::default()),
        dir.path(),
        "r",
        "\
set s \"[string repeat ( 50000]1[string repeat ) 50000]\"
catch {expr $s} m o
print [dict get $o -errorcode]
set n \"[string repeat ! 200000]1\"
catch {expr $n} m o
print [dict get $o -errorcode]
set l \"set x [string repeat {[list } 30000]1[string repeat \\] 30000]\"
catch {eval $l} m o
print [dict get $o -errorcode]
print \"still here\"
proc f {} { expr {(((((((((([f]))))))))))} }
f
",
    );
    assert_eq!(
        r.printed(),
        [
            "SC APP1323 {}",
            "SC APP1323 {}",
            "SC APP1323 {}",
            "still here"
        ]
    );
    let e = r.report.error.unwrap();
    assert_eq!(e.code(), "APP1323");
    assert!(
        e.diagnostic().message.contains("nested"),
        "{}",
        e.diagnostic().message
    );
}

#[test]
fn a_huge_value_is_app1324_and_catch_sees_it() {
    let dir = tempfile::tempdir().unwrap();
    let r = run_tcl(
        registry(&CancelHandle::default()),
        dir.path(),
        "r",
        "\
catch {string repeat abcd 1000000000000} m o
print [dict get $o -errorcode]
print $m
lrepeat 1000000000000 a
",
    );
    assert_eq!(
        r.printed(),
        [
            "SC APP1324 {}",
            "string repeat makes a string longer than 2147483647 bytes"
        ]
    );
    assert_eq!(r.code(), Some("APP1324"));
}

#[test]
fn a_procedure_cannot_take_the_name_of_a_command_of_flow_scripts() {
    let dir = tempfile::tempdir().unwrap();
    let r = run_tcl(
        registry(&CancelHandle::default()),
        dir.path(),
        "r",
        "\
foreach n {while for puts print source parray knob checkpoint.save info proc t.grow} {
    catch {proc $n {} { return mine }} m o
    print \"$n [dict get $o -errorcode]\"
}
proc helper {} { return mine }
catch {rename helper puts} m o
print \"rename [dict get $o -errorcode]: $m\"
proc set_up {} { return fine }
print [set_up]
",
    );
    assert_eq!(r.report.error, None);
    let printed = r.printed();
    let names = [
        "while",
        "for",
        "puts",
        "print",
        "source",
        "parray",
        "knob",
        "checkpoint.save",
        "info",
        "proc",
        "t.grow",
    ];
    for (line, n) in printed.iter().zip(names) {
        assert_eq!(*line, format!("{n} SC APP1325 {{}}"));
    }
    assert_eq!(
        printed[names.len()],
        "rename SC APP1325 {}: `puts` is a command of flow scripts, so a procedure cannot take \
         its name"
    );
    assert_eq!(printed[names.len() + 1], "fine");
}

#[test]
fn info_commands_lists_what_a_script_can_run() {
    let dir = tempfile::tempdir().unwrap();
    let r = run_tcl(
        registry(&CancelHandle::default()),
        dir.path(),
        "r",
        "\
proc mine {} {}
foreach p {time assert_eq open set puts glob checkpoint.save knob t.grow mine} {
    print \"$p <[info commands $p]>\"
}
print [llength [info commands t.*]]
",
    );
    assert_eq!(r.report.error, None);
    assert_eq!(
        r.printed(),
        [
            "time <>",
            "assert_eq <>",
            "open <>",
            "set <set>",
            "puts <puts>",
            "glob <glob>",
            "checkpoint.save <checkpoint.save>",
            "knob <knob>",
            "t.grow <t.grow>",
            "mine <mine>",
            "12",
        ]
    );
}
