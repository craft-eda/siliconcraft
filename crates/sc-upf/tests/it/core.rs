//! The core of the reader: commands, errors, scopes and `load_upf`.

use craft_api::diag::{Location, Severity};
use craft_core::hier_name::{Form, HierPath};
use sc_upf::{CommandKind, MAX_DIAGS, MAX_LOAD_DEPTH};

use crate::{View, codes, run, run_in, run_many};

fn p(text: &str) -> HierPath {
    HierPath::parse(Form::Flat, text).unwrap()
}

fn two_level() -> View {
    View::new(
        "top",
        &[("u1", "mod_a"), ("u1/in", "mod_b"), ("u2", "mod_a")],
        &[("", "leaf1"), ("u1", "cell")],
    )
}

#[test]
fn an_unknown_command_is_upf0001() {
    let r = run("upf_version 3.1\nfoo_bar 1\n");
    let d = r.errs();
    assert_eq!(codes(d), ["UPF0001"]);
    assert!(
        d[0].message.starts_with("line 2 of /upf/main.upf:"),
        "{}",
        d[0].message
    );
    assert!(d[0].message.contains("`foo_bar`"), "{}", d[0].message);
    // The location is the span of the command.
    let Some(Location::Span { start, end, file }) = d[0].locations.first() else {
        panic!("no span")
    };
    assert_eq!((*start, *end, file.as_str()), (16, 25, "/upf/main.upf"));
}

#[test]
fn an_earlier_version_command_is_its_own_error() {
    for c in [
        "set_isolation_control",
        "set_retention_control",
        "map_isolation_cell",
        "map_level_shifter_cell",
    ] {
        let r = run(&format!("upf_version 3.1\n{c} x -y\n"));
        let d = r.errs();
        assert_eq!(codes(d), ["UPF0002"], "{c}");
        assert!(d[0].message.contains(&format!("`{c}`")), "{}", d[0].message);
        assert!(d[0].message.starts_with("line 2 "), "{}", d[0].message);
    }
}

#[test]
fn upf_version_2_0_is_a_note() {
    let r = run("upf_version 2.0\n");
    let (m, notes) = r.ok();
    assert_eq!(codes(notes), ["UPF0003"]);
    assert_eq!(notes[0].severity(), Severity::Note);
    assert!(notes[0].message.contains("2.0"), "{}", notes[0].message);
    assert_eq!(m.commands.len(), 1);
    assert_eq!(
        m.commands[0].kind,
        CommandKind::UpfVersion {
            version: "2.0".into()
        }
    );
    // 3.1 is the version of the standard: no note; the query form gives it and records nothing.
    let r = run("upf_version 3.1\nif {[upf_version] ne {3.1}} { error wrong }\n");
    let (m, notes) = r.ok();
    assert!(notes.is_empty(), "{notes:?}");
    assert_eq!(m.commands.len(), 1);
}

#[test]
fn a_caught_error_fails_the_read() {
    // A command with a missing argument.
    let r = run("catch { set_scope }\nupf_version 3.1\n");
    let d = r.errs();
    assert_eq!(codes(d), ["UPF0010", "UPF0004"]);
    assert!(
        d[0].message.contains("usage: set_scope instance"),
        "{}",
        d[0].message
    );
    assert!(
        d[1].message.contains("UPF0010") && d[1].message.starts_with("line 1 "),
        "{}",
        d[1].message
    );
    // A command that fails on its own rule.
    let r = run("catch { end_power_model }\n");
    assert_eq!(codes(r.errs()), ["UPF0137", "UPF0004"]);
    // An unknown command and a refused host service, caught: the dispatch keeps them.
    let r = run("catch { nosuch 1 }\ncatch { exec ls }\n");
    assert_eq!(
        codes(r.errs()),
        ["UPF0001", "UPF0004", "UPF0006", "UPF0004"]
    );
    // The error that ends the read is not marked as caught.
    let r = run("catch { set_scope }\nset_scope a b\n");
    assert_eq!(codes(r.errs()), ["UPF0010", "UPF0004", "UPF0010"]);
    // An error the script raises itself is its own business when it catches it.
    let r = run("catch { error boom }\ncatch { throw {UPF ERR 0} forged }\nupf_version 3.1\n");
    let (m, notes) = r.ok();
    assert_eq!(notes, []);
    assert_eq!(m.commands.len(), 1);
}

#[test]
fn a_script_throw_of_a_sandbox_code_is_a_plain_error() {
    for code in [
        "SANDBOX UNKNOWN foo",
        "SANDBOX REFUSED exec",
        "UPF ERR 0",
        "UPF ERR 7",
    ] {
        let r = run(&format!("throw {{{code}}} {{it failed}}\n"));
        let d = r.errs();
        assert_eq!(codes(d), ["UPF0005"], "{code}");
        if code.starts_with("UPF") {
            assert!(d[0].message.contains("it failed"), "{}", d[0].message);
        }
    }
    let r = run("upf_version 3.1\nerror boom\n");
    let d = r.errs();
    assert_eq!(codes(d), ["UPF0005"]);
    assert!(d[0].message.starts_with("line 2 of "), "{}", d[0].message);
}

#[test]
fn a_failing_load_upf_restores_the_scope() {
    let files = [("/upf/inner.upf", "set_scope bogus\n")];
    let r = run_in(
        "catch { load_upf inner.upf -scope u1 }\nset_scope ..\n",
        &files,
        two_level(),
    );
    let d = r.errs();
    // The error of the loaded file, the catch, and `..` at the design top instance: the scope
    // went back to the top when the loaded file failed.
    assert_eq!(codes(d), ["UPF0018", "UPF0004", "UPF0017"], "{d:#?}");
    assert!(
        d[0].message.starts_with("line 1 of /upf/inner.upf:"),
        "{}",
        d[0].message
    );
    assert!(d[0].message.contains("`/u1/bogus`"), "{}", d[0].message);
    // The design top instance and module are back too: `/` is the top, the module is `top`.
    let r = run_in(
        "catch { load_upf inner.upf -scope u1 }\nset_scope /\nset_design_top top\n",
        &files,
        two_level(),
    );
    assert_eq!(codes(r.errs()), ["UPF0018", "UPF0004"]);
}

#[test]
fn a_loaded_file_runs_in_the_scope_of_its_instance_and_the_scope_returns() {
    let files = [(
        "/upf/inner.upf",
        "set_design_top mod_a\nset scope_was [set_scope in]\nset_design_top mod_a\nset back [set_scope /]\n\
         if {$scope_was ne {/}} { error scope_was=$scope_was }\nif {$back ne {/in}} { error back=$back }\n",
    )];
    let r = run_in(
        "load_upf inner.upf -scope u1\nset_design_top top\nset_scope u2\n",
        &files,
        two_level(),
    );
    let (m, notes) = r.ok();
    assert!(notes.is_empty(), "{notes:?}");
    let kinds: Vec<(&CommandKind, String)> = m
        .commands
        .iter()
        .map(|c| (&c.kind, c.scope.as_flat().to_owned()))
        .collect();
    assert_eq!(kinds.len(), 7, "{kinds:?}");
    assert!(
        matches!(&kinds[0], (CommandKind::LoadUpf { scopes, .. }, s) if *scopes == [p("u1")] && s.is_empty())
    );
    assert_eq!(
        kinds[1],
        (
            &CommandKind::SetDesignTop {
                module: "mod_a".into()
            },
            "u1".into()
        )
    );
    assert_eq!(
        kinds[2],
        (&CommandKind::SetScope { to: p("u1/in") }, "u1".into())
    );
    assert_eq!(
        kinds[3],
        (
            &CommandKind::SetDesignTop {
                module: "mod_a".into()
            },
            "u1/in".into()
        )
    );
    assert_eq!(
        kinds[4],
        (&CommandKind::SetScope { to: p("u1") }, "u1/in".into())
    );
    assert_eq!(
        kinds[5],
        (
            &CommandKind::SetDesignTop {
                module: "top".into()
            },
            String::new()
        )
    );
    assert_eq!(
        kinds[6],
        (&CommandKind::SetScope { to: p("u2") }, String::new())
    );
}

#[test]
fn a_module_other_than_the_design_top_module_is_a_warning() {
    let r = run("set_design_top other\n");
    let (m, notes) = r.ok();
    assert_eq!(codes(notes), ["UPF0023"]);
    assert_eq!(notes[0].severity(), Severity::Warning);
    assert!(
        notes[0].message.contains("set_design_top other") && notes[0].message.contains("`top`")
    );
    assert_eq!(m.commands.len(), 1);
}

#[test]
fn set_scope_dotdot_at_the_top_is_an_error() {
    let r = run("set_scope ..\n");
    let d = r.errs();
    assert_eq!(codes(d), ["UPF0017"]);
    assert!(d[0].message.contains("no parent"), "{}", d[0].message);
    // Below the top it goes to the parent; `.` stays; `/` goes to the top.
    let r = run_in(
        "set_scope u1/in\nset a [set_scope ..]\nset b [set_scope .]\nset c [set_scope /]\n\
         if {$a ne {/u1/in} || $b ne {/u1} || $c ne {/u1}} { error $a$b$c }\nset_scope ..\n",
        &[],
        two_level(),
    );
    assert_eq!(codes(r.errs()), ["UPF0017"]);
}

#[test]
fn set_scope_checks_the_design() {
    let r = run_in("set_scope nosuch\n", &[], two_level());
    let d = r.errs();
    assert_eq!(codes(d), ["UPF0018"]);
    assert!(d[0].message.contains("`/nosuch`"), "{}", d[0].message);
    let r = run_in("set_scope leaf1\n", &[], two_level());
    let d = r.errs();
    assert_eq!(codes(d), ["UPF0019"]);
    assert!(
        d[0].message.contains("leaf cell instance"),
        "{}",
        d[0].message
    );
    let r = run_in("set_scope u1/cell/below\n", &[], two_level());
    assert_eq!(codes(r.errs()), ["UPF0019"]);
    let r = run_in("set_scope a//b\n", &[], two_level());
    assert_eq!(codes(r.errs()), ["UPF0020"]);
    let r = run_in("set_scope {a\\/b}\n", &[], two_level());
    assert_eq!(codes(r.errs()), ["UPF0020"]);
    // A leading `/` names from the design top instance.
    let r = run_in(
        "set_scope u1\nset_scope /u2\nset_scope /u1/in\n",
        &[],
        two_level(),
    );
    r.ok();
}

#[test]
fn load_upf_reads_relative_to_the_loading_file() {
    let files = [
        ("/upf/sub/a.upf", "load_upf b.upf\nset_design_top top\n"),
        ("/upf/sub/b.upf", "set_design_top top\n"),
        ("/upf/b.upf", "error wrong_file\n"),
    ];
    let r = run_in(
        "load_upf sub/a.upf\nload_upf sub/../sub/b.upf\n",
        &files,
        View::flat(),
    );
    let (m, _) = r.ok();
    assert_eq!(
        m.files
            .iter()
            .map(|f| f.display().to_string())
            .collect::<Vec<_>>(),
        ["/upf/main.upf", "/upf/sub/a.upf", "/upf/sub/b.upf"]
    );
    let seen: Vec<(u32, u32)> = m.commands.iter().map(|c| (c.file, c.line)).collect();
    assert_eq!(seen, [(0, 1), (1, 1), (2, 1), (1, 2), (0, 2), (2, 1)]);
    assert!(matches!(
        m.commands[1].kind,
        CommandKind::LoadUpf { file: 2, .. }
    ));
}

#[test]
fn load_upf_outside_the_allowed_folders_is_refused() {
    let files = [("/secret.upf", "error leaked\n")];
    let r = run_in("load_upf ../secret.upf\n", &files, View::flat());
    let d = r.errs();
    assert_eq!(codes(d), ["UPF0013"]);
    assert!(d[0].message.contains("../secret.upf"), "{}", d[0].message);
    assert_eq!(
        r.opened,
        ["/upf/main.upf"],
        "the refused file was not opened"
    );
    // A file that is not there is its own code; a file named on the command line too.
    let r = run_in("load_upf nothere.upf\n", &[], View::flat());
    assert_eq!(codes(r.errs()), ["UPF0014"]);
    let r = run_many(&["/upf/none.upf"], "", &[], View::flat());
    let d = r.errs();
    assert_eq!(codes(d), ["UPF0014"]);
    assert!(!d[0].message.contains("line 0"), "{}", d[0].message);
    let r = run_many(&["/elsewhere/x.upf"], "", &[], View::flat());
    assert_eq!(codes(r.errs()), ["UPF0013"]);
}

#[test]
fn tcl_variables_and_loops_run() {
    let r = run(
        "foreach d {a b} { set x $d }\nset n 0\nfor {set i 0} {$i < 3} {incr i} { incr n $i }\n\
         proc twice {v} { return [expr {$v * 2}] }\nif {[twice $n] != 6} { error bad }\n\
         set l [list a b c]\nif {[llength $l] != 3 || [lindex $l 1] ne {b}} { error bad_list }\n",
    );
    let (m, notes) = r.ok();
    assert!(m.commands.is_empty() && notes.is_empty());
}

#[test]
fn commands_in_a_procedure_or_a_loop_carry_the_line_of_the_top_level_command() {
    let r = run(
        "# a comment\nproc f {} {\n  upf_version 2.0\n}\nforeach i {a b} {\n  upf_version 2.1\n}\n\
         set x [string length \\\n  abc]\nf\n",
    );
    let (m, _) = r.ok();
    let lines: Vec<(u32, String)> = m
        .commands
        .iter()
        .map(|c| match &c.kind {
            CommandKind::UpfVersion { version } => (c.line, version.clone()),
            k => panic!("{k:?}"),
        })
        .collect();
    assert_eq!(
        lines,
        [(5, "2.1".into()), (5, "2.1".into()), (10, "2.0".into())]
    );
}

#[test]
fn the_sandbox_refuses_host_services_and_names_of_commands() {
    for c in [
        "exec ls",
        "puts hi",
        "open /etc/passwd",
        "source other.upf",
        "file exists /",
        "after 1",
        "regexp a b",
    ] {
        let r = run(&format!("{c}\n"));
        let d = r.errs();
        assert_eq!(codes(d), ["UPF0006"], "{c}");
        assert!(
            d[0].message.contains(c.split(' ').next().unwrap()),
            "{}",
            d[0].message
        );
    }
    let r = run("proc set_scope {} {}\n");
    let d = r.errs();
    assert_eq!(codes(d), ["UPF0008"]);
    assert!(d[0].message.contains("`set_scope`"), "{}", d[0].message);
    let r = run("proc f {} { f }\nf\n");
    let d = r.errs();
    assert_eq!(codes(d), ["UPF0007"]);
    // The environment is empty.
    run("if {[info exists env(HOME)] || [info exists env(PATH)]} { error leaked }\n").ok();
}

#[test]
fn usage_errors_have_their_codes() {
    let r = run("set_scope\n");
    assert_eq!(codes(r.errs()), ["UPF0010"]);
    let r = run("set_scope a b\n");
    let d = r.errs();
    assert_eq!(codes(d), ["UPF0010"]);
    assert!(
        d[0].message.contains("takes 1 argument, not 2"),
        "{}",
        d[0].message
    );
    let r = run("load_upf f.upf -bogus\n");
    let d = r.errs();
    assert_eq!(codes(d), ["UPF0011"]);
    assert!(
        d[0].message.contains("`-bogus`") && d[0].message.contains("`load_upf`"),
        "{}",
        d[0].message
    );
    let r = run("load_upf f.upf -scope\n");
    assert_eq!(codes(r.errs()), ["UPF0010"]);
    let r = run_in("load_upf f.upf -scope u1 -scope u2\n", &[], two_level());
    assert_eq!(codes(r.errs()), ["UPF0012"]);
    let r = run_in("load_upf f.upf -scope {}\n", &[], two_level());
    assert_eq!(codes(r.errs()), ["UPF0010"]);
    let r = run("upf_version 3.1 3.2\n");
    assert_eq!(codes(r.errs()), ["UPF0010"]);
}

#[test]
fn a_second_scoped_load_for_the_same_instance_is_an_error() {
    let files = [("/upf/a.upf", "set_design_top mod_a\n")];
    let r = run_in(
        "load_upf a.upf -scope {u1 u2}\nload_upf a.upf -scope u1\n",
        &files,
        two_level(),
    );
    let d = r.errs();
    assert_eq!(codes(d), ["UPF0021"]);
    assert!(d[0].message.starts_with("line 2 "), "{}", d[0].message);
    // An instance that is not there ends the list; the ones before it have run.
    let r = run_in(
        "load_upf a.upf -scope {u1 nosuch u2}\n",
        &files,
        two_level(),
    );
    assert_eq!(codes(r.errs()), ["UPF0018"]);
}

#[test]
fn load_upf_globals_and_parameters() {
    let files = [
        ("/upf/g.upf", "set y 2\n"),
        (
            "/upf/p.upf",
            "if {$N != 64 || $M ne {x}} { error bad_params }\nset N 7\n",
        ),
    ];
    // 6.33: -hide_globals hides the variables and the procedures of the caller; the reader
    // cannot hide the procedures, so it is an error and the file is not run.
    let r = run_in("load_upf g.upf -hide_globals\n", &files, View::flat());
    let d = r.errs();
    assert_eq!(codes(d), ["UPF0073"]);
    assert_eq!(d[0].severity(), Severity::Error);
    assert!(
        d[0].message.contains("-hide_globals") && d[0].message.starts_with("line 1 "),
        "{}",
        d[0].message
    );
    assert_eq!(r.opened, ["/upf/main.upf"], "the loaded file is not opened");
    let r = run_in(
        "set x 1\nload_upf g.upf\nif {$y != 2} { error y_not_set }\n",
        &files,
        View::flat(),
    );
    r.ok();
    let r = run_in(
        "load_upf p.upf -parameters {{N 64} {M x}}\nif {$M ne {x}} { error m }\n",
        &files,
        View::flat(),
    );
    let (m, _) = r.ok();
    assert!(
        matches!(&m.commands[0].kind, CommandKind::LoadUpf { parameters, .. }
        if *parameters == [("N".to_owned(), "64".to_owned()), ("M".to_owned(), "x".to_owned())])
    );
    for bad in ["{{N}}", "{{N 1 2}}", "{{} 1}", "{{a-b 1}}", "{{}}"] {
        let r = run_in(
            &format!("load_upf p.upf -parameters {bad}\n"),
            &files,
            View::flat(),
        );
        let d = r.errs();
        assert_eq!(codes(d), ["UPF0022"], "{bad}");
    }
}

#[test]
fn load_upf_nests_to_a_limit() {
    let r = run_in("load_upf main.upf\n", &[], View::flat());
    let d = r.errs();
    assert_eq!(codes(d), ["UPF0016"]);
    assert!(
        d[0].message.contains(&MAX_LOAD_DEPTH.to_string()),
        "{}",
        d[0].message
    );
}

#[test]
fn return_ends_a_file_and_break_outside_a_loop_is_an_error() {
    let files = [("/upf/r.upf", "upf_version 2.0\nreturn\nupf_version 2.1\n")];
    let r = run_in("load_upf r.upf\nupf_version 2.2\n", &files, View::flat());
    let (m, _) = r.ok();
    let v: Vec<String> = m
        .commands
        .iter()
        .filter_map(|c| match &c.kind {
            CommandKind::UpfVersion { version } => Some(version.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(v, ["2.0", "2.2"]);
    let r = run("break\n");
    let d = r.errs();
    assert_eq!(codes(d), ["UPF0005"]);
    assert!(
        d[0].message.contains("outside of a loop"),
        "{}",
        d[0].message
    );
}

#[test]
fn files_run_in_order_each_from_the_design_top() {
    let r = run_many(
        &["/upf/main.upf", "/upf/two.upf"],
        "set_scope u1\nset shared 5\n",
        &[(
            "/upf/two.upf",
            "if {$shared != 5} { error variables_not_shared }\nset_scope ..\n",
        )],
        two_level(),
    );
    // One interpreter: the variable is seen. Each file starts at the top: `..` is an error.
    let d = r.errs();
    assert_eq!(codes(d), ["UPF0017"]);
    assert!(
        d[0].message.starts_with("line 2 of /upf/two.upf:"),
        "{}",
        d[0].message
    );
}

#[test]
fn tcl_syntax_errors_are_upf0005_at_the_line_of_the_command() {
    let r = run("upf_version 3.1\nset x {unclosed\nmore\n");
    let d = r.errs();
    assert_eq!(codes(d), ["UPF0005"]);
    assert!(d[0].message.starts_with("line 2 "), "{}", d[0].message);
    let r = run("set x [string length abc\n");
    assert_eq!(codes(r.errs()), ["UPF0005"]);
}

#[test]
fn hostile_text_does_not_panic_or_overflow() {
    let deep = format!("set x {}1{}\n", "[expr ".repeat(20000), "]".repeat(20000));
    let r = run(&deep);
    r.errs();
    let braces = format!("set x {}\n", "{".repeat(100_000));
    run(&braces).errs();
    let sample = "upf_version 3.1\nproc f {a} { return [string length $a] }\nforeach i {1 2} { set x \"a[f $i]b\" }\n\
                  load_upf x.upf -scope {a b}; # c\nset_scope {a/b}\n";
    for i in 0..=sample.len() {
        if sample.is_char_boundary(i) {
            let _ = run(&sample[..i]);
        }
    }
}

#[test]
fn diagnostics_are_bounded() {
    let r = run("for {set i 0} {$i < 3000} {incr i} { catch { nosuch } }\n");
    let d = r.errs();
    assert_eq!(d.last().unwrap().code().as_str(), "UPF0025");
    // Each kept error is followed by its caught diagnostic.
    assert!(d.len() <= 2 * MAX_DIAGS + 1, "{}", d.len());
    assert!(
        d.last().unwrap().message.contains("were not kept"),
        "{}",
        d.last().unwrap().message
    );
}

#[test]
fn return_ends_the_named_file_too_and_return_code_error_is_an_error() {
    let r = run("upf_version 2.0\nreturn\nupf_version 2.1\n");
    let (m, _) = r.ok();
    assert_eq!(m.commands.len(), 1);
    // `return` inside a procedure still only leaves the procedure.
    let r = run("proc f {} { return 1; upf_version 2.5 }\nf\nif {1} { upf_version 2.0 }\n");
    assert_eq!(r.ok().0.commands.len(), 1);
    let r = run("return -code error boom\nupf_version 2.1\n");
    let d = r.errs();
    assert_eq!(codes(d), ["UPF0005"]);
    assert!(d[0].message.contains("boom"), "{}", d[0].message);
    let files = [("/upf/e.upf", "return -code error inner_boom\n")];
    let r = run_in("catch { load_upf e.upf }\n", &files, View::flat());
    let d = r.errs();
    assert_eq!(codes(d), ["UPF0005", "UPF0004"], "{d:#?}");
    assert!(
        d[0].message.contains("inner_boom") && d[0].message.starts_with("line 1 of /upf/e.upf"),
        "{}",
        d[0].message
    );
}

#[test]
fn a_caught_load_of_a_failing_file_still_fails_the_read() {
    // A plain Tcl error and a syntax error in the loaded file, a bad list, a parameter that
    // cannot be set: each is kept when it happens.
    let files = [
        ("/upf/p.upf", "error plain\n"),
        ("/upf/s.upf", "set x {open\n"),
        ("/upf/ok.upf", ""),
    ];
    for (text, code) in [
        ("catch { load_upf p.upf }\n", "UPF0005"),
        ("catch { load_upf s.upf }\n", "UPF0005"),
        ("catch { load_upf ok.upf -scope \"\\{\" }\n", "UPF0010"),
        (
            "array set p {x 1}\ncatch { load_upf ok.upf -parameters {{p 1}} }\n",
            "UPF0022",
        ),
    ] {
        let r = run_in(text, &files, View::flat());
        assert_eq!(codes(r.errs()), [code, "UPF0004"], "{text}");
    }
    // The place of the failure does not leak: the error after the caught load is at its own line.
    let r = run_in(
        "if 1 { catch { load_upf p.upf }; error x }\n",
        &files,
        View::flat(),
    );
    let d = r.errs();
    assert_eq!(codes(d), ["UPF0005", "UPF0004", "UPF0005"]);
    assert!(
        d[2].message.starts_with("line 1 of /upf/main.upf"),
        "{}",
        d[2].message
    );
}

#[test]
fn a_malformed_list_is_a_plain_tcl_error() {
    // molt-forked reports an unterminated quote in a list as an error (it panicked before).
    // A file may catch it; an uncaught one fails the read as UPF0005.
    let r = run("catch { lindex {a \"b} 0 }\nupf_version 3.1\n");
    r.ok();
    let r = run("lindex {a \"b} 0\n");
    let d = r.errs();
    assert_eq!(codes(d), ["UPF0005"]);
    assert!(
        d[0].message.contains("unmatched open quote in list"),
        "{}",
        d[0].message
    );
}
