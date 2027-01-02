//! Errors: `catch` and `try` see `{SC <code> <step path>}`; fatal errors pass through them.

use craft_tcl::TclLimits;
use sc_app::script::ScriptLimits;
use sc_app::session::CancelHandle;

use crate::{registry, run_file, run_tcl, script};

#[test]
fn catch_and_try_see_the_code_and_the_step_path() {
    let dir = tempfile::tempdir().unwrap();
    let r = run_tcl(
        registry(&CancelHandle::default()),
        dir.path(),
        "r",
        "\
t.grow -n 2
set rc [catch {t.panic} msg opts]
print \"rc=$rc code=[dict get $opts -errorcode]\"
try {
    t.panic -label again
} trap {SC KRN0004} {m o} {
    print \"trapped [lindex [dict get $o -errorcode] 2]\"
}
try { t.grow 5 } trap {SC APP1322} {m} { print \"word: $m\" }
t.grow -n 1
",
    );
    assert_eq!(r.report.error, None);
    assert_eq!(
        r.printed(),
        [
            "rc=1 code=SC KRN0004 t.panic",
            "trapped again",
            "word: `5` in the call of `t.grow` is not an option; give each parameter as \
             `-name value`",
        ]
    );
    assert_eq!(r.steps(), ["t.grow", "t.panic", "again", "t.grow_2"]);
    assert!(!r.report.report.ok);
}

#[test]
fn an_uncaught_call_error_ends_the_script_with_its_code() {
    let dir = tempfile::tempdir().unwrap();
    let r = run_tcl(
        registry(&CancelHandle::default()),
        dir.path(),
        "r",
        "proc place {} { t.panic -label boom }\nplace\nt.grow -n 1\n",
    );
    let e = r.report.error.clone().unwrap();
    assert_eq!(e.code(), "KRN0004");
    assert_eq!(e.step(), Some("place.boom"));
    assert_eq!(r.steps(), ["place.boom"]);
    assert_eq!(r.events().matches("KRN0004").count(), 1);
}

#[test]
fn a_caught_and_raised_error_is_recorded_once() {
    let dir = tempfile::tempdir().unwrap();
    let r = run_tcl(
        registry(&CancelHandle::default()),
        dir.path(),
        "r",
        "\
if {[catch {t.panic} m o]} {
    t.grow -n 1
    error $m [dict get $o -errorinfo] [dict get $o -errorcode]
}
",
    );
    let e = r.report.error.clone().unwrap();
    assert_eq!(e.code(), "KRN0004");
    assert_eq!(e.step(), Some("t.panic"));
    let events = r.events();
    assert_eq!(events.matches("KRN0004").count(), 1, "{events}");
    // A refused call raised again is recorded once too, at the end.
    let r = run_tcl(
        registry(&CancelHandle::default()),
        dir.path(),
        "q",
        "catch {t.grow -n x} m o\nerror $m {} [dict get $o -errorcode]\n",
    );
    assert_eq!(r.code(), Some("APP1305"));
    assert_eq!(r.events().matches("APP1305").count(), 1);
}

#[test]
fn a_tcl_error_ends_the_script_with_app1320_and_the_stack_in_the_payload() {
    let dir = tempfile::tempdir().unwrap();
    let r = run_tcl(
        registry(&CancelHandle::default()),
        dir.path(),
        "r",
        "proc f {} { error \"no route\" }\nf\n",
    );
    let e = r.report.error.clone().unwrap();
    assert_eq!(e.code(), "APP1320");
    assert_eq!(e.diagnostic().message, "no route");
    let stack = e.diagnostic().payload["tcl_stack"].as_str().unwrap();
    assert!(stack.contains("while executing"), "{stack}");
    assert!(r.events().contains("APP1320"));
}

#[test]
fn an_unknown_command_is_app1303() {
    let dir = tempfile::tempdir().unwrap();
    let r = run_tcl(
        registry(&CancelHandle::default()),
        dir.path(),
        "r",
        "plac.global -init center\n",
    );
    assert_eq!(r.code(), Some("APP1303"));
    assert!(
        r.report
            .error
            .unwrap()
            .diagnostic()
            .message
            .contains("`plac.global`")
    );
}

/// Every construct that could stop an error: `catch`, `try` with `on error` and `finally`.
const CATCH_ALL: &str = "\
catch { BODY }
try { BODY } on error {} { print caught } finally { print finally }
print reached
";

#[test]
fn the_call_limit_passes_through_catch_and_try() {
    let dir = tempfile::tempdir().unwrap();
    let file = script(
        dir.path(),
        &format!(
            "t.grow -n 1\n{}",
            CATCH_ALL.replace("BODY", "while 1 { t.grow -n 1 }")
        ),
    );
    let r = run_file(
        registry(&CancelHandle::default()),
        &file,
        &dir.path().join("r"),
        ScriptLimits { max_calls: 3 },
        TclLimits::default(),
        CancelHandle::default(),
    );
    assert_eq!(r.code(), Some("APP1309"));
    assert!(r.printed().is_empty(), "{:?}", r.printed());
    assert_eq!(r.steps(), ["t.grow", "t.grow_2", "t.grow_3"]);
}

#[test]
fn the_recursion_limit_passes_through_catch_and_try() {
    let dir = tempfile::tempdir().unwrap();
    let r = run_tcl(
        registry(&CancelHandle::default()),
        dir.path(),
        "r",
        &format!("proc f {{}} {{ f }}\n{}", CATCH_ALL.replace("BODY", "f")),
    );
    let e = r.report.error.clone().unwrap();
    assert_eq!(e.code(), "APP1319");
    assert!(
        e.diagnostic().message.contains("1000"),
        "{}",
        e.diagnostic().message
    );
    assert!(r.printed().is_empty(), "{:?}", r.printed());
    // The stack the deepest nesting took, measured by the dispatch.
    assert_eq!(r.used.depth, craft_tcl::DEFAULT_MAX_DEPTH);
    let per_level = r.used.bytes / r.used.depth;
    eprintln!(
        "stack: {} bytes at depth {}, {per_level} bytes per level, stack {} bytes",
        r.used.bytes,
        r.used.depth,
        craft_tcl::STACK_BYTES
    );
    assert!(per_level * craft_tcl::DEFAULT_MAX_DEPTH * 4 < craft_tcl::STACK_BYTES);
}

#[test]
fn a_cancel_passes_through_catch_and_try() {
    let dir = tempfile::tempdir().unwrap();
    let cancel = CancelHandle::default();
    let file = script(
        dir.path(),
        &format!(
            "catch {{ t.cancel }}\n{}",
            CATCH_ALL.replace("BODY", "t.grow -n 1")
        ),
    );
    let r = run_file(
        registry(&cancel),
        &file,
        &dir.path().join("r"),
        ScriptLimits::default(),
        TclLimits::default(),
        cancel,
    );
    assert_eq!(r.code(), Some("APP1317"));
    assert!(r.printed().is_empty(), "{:?}", r.printed());
    assert_eq!(r.steps(), ["t.cancel"]);
}

#[test]
fn a_loop_that_calls_no_command_stops_at_a_cancel() {
    for body in ["while 1 {}", "for {} 1 {} {}"] {
        let dir = tempfile::tempdir().unwrap();
        let cancel = CancelHandle::default();
        let file = script(dir.path(), &format!("{body}\nprint reached\n"));
        let later = cancel.clone();
        let canceller = std::thread::Builder::new()
            .spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(200));
                later.request();
            })
            .unwrap();
        let r = run_file(
            registry(&cancel),
            &file,
            &dir.path().join("r"),
            ScriptLimits::default(),
            TclLimits::default(),
            cancel,
        );
        canceller.join().unwrap();
        assert_eq!(r.code(), Some("APP1317"), "{body}");
        assert!(r.printed().is_empty());
    }
}

/// The stack per nesting level of several ways to nest, each run to the recursion limit on the
/// thread of the interpreter: the limit is reached with the stack to spare, and the largest
/// level is what `STACK_BYTES` is sized from.
#[test]
fn every_way_to_nest_reaches_the_limit_with_stack_to_spare() {
    let patterns = [
        "proc f {} { f }\nf",
        "proc f {n} { if {$n >= 0} { return [f [expr {$n + 1}]] } }\nf 0",
        "set s {eval $s}\neval $s",
        "proc f {} { catch { try { f } finally {} } }\nf",
        "proc f {} { foreach x {1} { while 1 { f } } }\nf",
        "proc f {} { switch a { a { f } } }\nf",
        "proc f {} { uplevel 1 { f } }\nf",
        "proc f {} { lmap x {1} { foreach {k v} {a 1} { f } } }\nf",
        "proc f {} { expr {[f] + 1} }\nf",
    ];
    let mut worst = 0;
    for p in patterns {
        let dir = tempfile::tempdir().unwrap();
        let r = run_tcl(registry(&CancelHandle::default()), dir.path(), "r", p);
        let code = r.code();
        let per_level = r.used.bytes / r.used.depth.max(1);
        eprintln!(
            "stack: {per_level} bytes per level, {} bytes at depth {}, {code:?}: {}",
            r.used.bytes,
            r.used.depth,
            p.lines().next().unwrap()
        );
        assert_eq!(r.used.depth, craft_tcl::DEFAULT_MAX_DEPTH, "{p}");
        worst = worst.max(per_level);
    }
    eprintln!("stack: worst {worst} bytes per level");
    assert!(worst * craft_tcl::DEFAULT_MAX_DEPTH * 4 < craft_tcl::STACK_BYTES);
}
