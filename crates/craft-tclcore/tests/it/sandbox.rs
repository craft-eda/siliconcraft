//! No host service is reachable, the limits are typed errors and host commands run.

use craft_tclcore::{Limits, TclError, TclLimitError};

use crate::{run, run_with};

#[test]
fn the_sandbox_has_no_host_services() {
    for c in [
        "exec x",
        "open x",
        "file exists /",
        "glob *",
        "pwd",
        "clock seconds",
        "time {set a 1}",
        "exit",
        "puts x",
        "parray a",
        "source /etc/passwd",
        "after 1",
        "socket x 1",
    ] {
        let (r, _) = run(c);
        let name = c.split(' ').next().unwrap();
        assert_eq!(
            r,
            Err(TclError::Refused {
                command: name.to_owned()
            }),
            "{c}"
        );
    }
    // The error is catchable and carries its code, as a host command's error does.
    let (r, _) = run("catch {exec x} m o\ndict get $o -errorcode");
    assert_eq!(r.unwrap(), "SANDBOX REFUSED exec");
    // `env` starts empty.
    assert_eq!(run("info exists env").0.unwrap(), "0");
    assert_eq!(run("array size env").0.unwrap(), "0");
    // `info commands` lists none of them, and lists the host's commands.
    let (r, _) = run("info commands");
    let list = r.unwrap();
    let names: Vec<&str> = list.split(' ').collect();
    for c in [
        "exec", "open", "file", "env", "glob", "clock", "time", "exit", "puts", "parray", "source",
        "after", "socket",
    ] {
        assert!(!names.contains(&c), "`info commands` lists {c}");
    }
    assert!(names.contains(&"rec") && names.contains(&"fail") && names.contains(&"foreach"));
    let list = run("info commands re*").0.unwrap();
    let matched: Vec<&str> = list.split(' ').collect();
    assert!(
        matched.contains(&"rec") && matched.contains(&"return"),
        "{list}"
    );
    assert!(!matched.contains(&"set"), "{list}");
}

#[test]
fn a_procedure_may_take_the_name_of_a_refused_command_but_not_a_host_command() {
    let (r, _) = run("proc exec {} { return 1 }\nexec");
    assert_eq!(r.unwrap(), "1");
    let (r, _) = run("proc rec {} { return 1 }");
    assert_eq!(
        r,
        Err(TclError::Reserved {
            command: "rec".into()
        })
    );
    let (r, _) = run("proc g {} {}\nrename g rec");
    assert_eq!(
        r,
        Err(TclError::Reserved {
            command: "rec".into()
        })
    );
}

#[test]
fn limits_map_to_typed_errors() {
    // Commands nest deeper than the limit: Depth.
    let (r, _) = run("proc f {} { f }\nf");
    assert!(
        matches!(
            r,
            Err(TclError::Limit {
                kind: TclLimitError::Depth,
                ..
            })
        ),
        "{r:?}"
    );
    let limits = Limits {
        max_depth: 10,
        ..Limits::default()
    };
    let (r, _) = run_with(
        "proc f {n} { if {$n > 0} { f [expr {$n - 1}] } }\nf 3",
        limits,
    );
    assert_eq!(r.unwrap(), "");
    let (r, _) = run_with(
        "proc f {n} { if {$n > 0} { f [expr {$n - 1}] } }\nf 50",
        limits,
    );
    assert!(
        matches!(
            r,
            Err(TclError::Limit {
                kind: TclLimitError::Depth,
                ..
            })
        ),
        "{r:?}"
    );
    // Nesting without a command: Nesting.
    let (r, _) = run("expr [string repeat ( 50000]1[string repeat ) 50000]");
    assert!(
        matches!(
            r,
            Err(TclError::Limit {
                kind: TclLimitError::Nesting,
                ..
            })
        ),
        "{r:?}"
    );
    // A value too large to make: Size.
    let (r, _) = run("string repeat abc 1000000000000");
    assert!(
        matches!(
            r,
            Err(TclError::Limit {
                kind: TclLimitError::Size,
                ..
            })
        ),
        "{r:?}"
    );
    // A script that catches a limit still sees its code.
    let (r, _) = run("catch {string repeat abc 1000000000000} m o\ndict get $o -errorcode");
    assert_eq!(r.unwrap(), "MOLT LIMIT SIZE");
}

#[test]
fn host_commands_run_with_their_context_and_raise_typed_errors() {
    let (r, seen) = run("foreach d {a b} { rec $d [expr {1 + 1}] }\nrec done");
    assert_eq!(r.unwrap(), "");
    assert_eq!(seen, ["a 2", "b 2", "done"]);
    let (r, seen) = run("rec before\nfail\nrec after");
    assert_eq!(
        r,
        Err(TclError::Script {
            message: "it failed".into(),
            code: vec!["UPF".into(), "T1".into()],
            stack: match &r {
                Err(TclError::Script { stack, .. }) => stack.clone(),
                _ => String::new(),
            },
        })
    );
    assert_eq!(seen, ["before"]);
    let (r, _) = run("nosuchcommand 1");
    assert_eq!(
        r,
        Err(TclError::Unknown {
            command: "nosuchcommand".into()
        })
    );
    // `return` at the top ends the script with its value; `break` outside a loop is an error.
    assert_eq!(run("return 5\nrec x").0.unwrap(), "5");
    assert!(matches!(run("break").0, Err(TclError::Script { .. })));
}

#[test]
fn variables_loops_and_procedures_run() {
    let (r, seen) = run(
        "set total 0\nfor {set i 0} {$i < 3} {incr i} { incr total $i }\nproc sq {x} { expr {$x * $x} }\nrec [sq 4] $total",
    );
    assert_eq!(r.unwrap(), "");
    assert_eq!(seen, ["16 3"]);
}

#[test]
fn an_observer_sees_the_refusals_a_script_catches() {
    use crate::{COMMANDS, Rec};
    use craft_tclcore::{STACK_BYTES, Sandbox, run_on_stack};

    fn observe(rec: &mut Rec, e: &TclError) {
        rec.seen.push(format!("{e:?}"));
    }
    let seen = run_on_stack(STACK_BYTES, || {
        let mut sb =
            Sandbox::with_observer(Rec::default(), COMMANDS, Limits::default(), Some(observe));
        let r = sb.run("catch {nosuch 1}\ncatch {exec x}\ncatch {proc rec {} {}}\nrec ok");
        assert!(r.is_ok(), "{r:?}");
        sb.into_host().seen
    })
    .unwrap();
    assert_eq!(seen.len(), 4, "{seen:?}");
    assert!(
        seen[0].contains("Unknown") && seen[0].contains("nosuch"),
        "{seen:?}"
    );
    assert!(
        seen[1].contains("Refused") && seen[1].contains("exec"),
        "{seen:?}"
    );
    assert!(seen[2].contains("Reserved"), "{seen:?}");
    assert_eq!(seen[3], "ok");
}
