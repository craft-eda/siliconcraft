//! `find_objects` (6.31): the patterns of 6.31.2 and 6.31.3, the object types, the leaf options,
//! the scope rules, and the objects the file made earlier (8.3.2 a).

use sc_upf::model::Direction;

use crate::{View, codes, run_in};

fn design() -> View {
    View::new(
        "top",
        &[
            ("u1", "mod_a"),
            ("u1/s", "mod_b"),
            ("u2", "mod_a"),
            ("macro", "mod_m"),
            ("macro/in", "mod_x"),
        ],
        &[],
    )
    .leaf("", "a", "INV")
    .leaf("", "bc0", "BUF")
    .leaf("", "bc1", "BUF")
    .leaf("", "bc2", "BUF")
    .leaf("", "bc4", "BUF")
    .leaf("", "d4f", "BUF")
    .leaf("", "daf", "BUF")
    .leaf("", "e12", "BUF")
    .leaf("", "ef", "BUF")
    .leaf("", "g[0]", "BUF")
    .leaf("u1", "inv1", "INV")
    .leaf("u1/s", "q1", "DFF")
    .leaf("macro/in", "m1", "INV")
    .attr("", "macro", "UPF_is_hard_macro", "TRUE")
    .port("", "clk", Some(Direction::In))
    .port("", "rst", Some(Direction::In))
    .port("", "q", Some(Direction::Out))
    .port("", "io", None)
    .port("u1", "p", Some(Direction::In))
    .net("", "w1")
    .net("", "w2")
    .process("", "proc1")
    .pins("INV", &["VDD", "VSS"])
    .pins("DFF", &["VDD", "VNW", "VSS"])
}

/// Runs `setup` and then the `find_objects` command `cmd`, and fails unless it gives `want`.
fn check(setup: &str, cmd: &str, want: &[&str]) {
    let list: Vec<String> = want.iter().map(|w| format!("{{{w}}}")).collect();
    let text = format!(
        "{setup}\nset r [{cmd}]\nif {{$r ne [list {}]}} {{ error \"got: $r\" }}\n",
        list.join(" ")
    );
    let run = run_in(&text, &[], design());
    let (_, notes) = run.ok();
    assert!(
        notes
            .iter()
            .all(|n| n.severity() == craft_api::diag::Severity::Note),
        "{cmd}: {notes:#?}"
    );
}

fn fails(text: &str, code: &str) -> String {
    let run = run_in(text, &[], design());
    let d = run.errs();
    let first = d
        .iter()
        .find(|d| d.severity() == craft_api::diag::Severity::Error)
        .unwrap();
    assert_eq!(first.code().as_str(), code, "{d:#?}");
    first.message.clone()
}

#[test]
fn find_objects_patterns_and_regexp() {
    // The examples of 6.31.3.
    check("", "find_objects . -pattern a -object_type inst", &["a"]);
    check(
        "",
        "find_objects . -pattern {bc[0-3]} -object_type inst",
        &["bc0", "bc1", "bc2"],
    );
    check(
        "",
        "find_objects . -pattern e* -object_type inst",
        &["e12", "ef"],
    );
    check(
        "",
        "find_objects . -pattern d?f -object_type inst",
        &["d4f", "daf"],
    );
    check(
        "",
        "find_objects . -pattern {g\\[0\\]} -object_type inst",
        &["g[0]"],
    );
    check(
        "",
        "find_objects . -pattern {{a,ef}} -object_type inst",
        &["a", "ef"],
    );
    // `*` never matches `/`; a part with `/` descends, also without -transitive.
    check(
        "",
        "find_objects . -pattern u1/s/q* -object_type inst",
        &["u1/s/q1"],
    );
    check(
        "",
        "find_objects . -pattern u*/s/q1 -object_type inst",
        &["u1/s/q1"],
    );
    check(
        "",
        "find_objects . -pattern u* -object_type inst",
        &["u1", "u2"],
    );
    check(
        "",
        "find_objects . -pattern *1 -object_type inst",
        &["bc1", "u1"],
    );
    check("", "find_objects . -pattern s/q* -object_type inst", &[]);
    // Transitive: the last parts of the name match, at any depth.
    check(
        "",
        "find_objects . -pattern s/q* -object_type inst -transitive",
        &["u1/s/q1"],
    );
    check(
        "",
        "find_objects . -pattern q* -transitive TRUE",
        &["q", "u1/s/q1"],
    );
    check("", "find_objects . -pattern q* -transitive FALSE", &["q"]);
    check(
        "",
        "find_objects . -pattern inv* -object_type inst -transitive",
        &["u1/inv1"],
    );
    // Regular expressions match the name unanchored (as `regexp` does), exact does not expand.
    check(
        "",
        "find_objects . -regexp -pattern {^bc[24]$} -object_type inst",
        &["bc2", "bc4"],
    );
    check(
        "",
        "find_objects . -regexp -pattern c1 -object_type inst",
        &["bc1"],
    );
    check(
        "",
        "find_objects . -exact -pattern bc0 -object_type inst",
        &["bc0"],
    );
    check(
        "",
        "find_objects . -exact -pattern {b*} -object_type inst",
        &[],
    );
    check(
        "",
        "find_objects . -exact -pattern u1/s/q1 -object_type inst",
        &["u1/s/q1"],
    );
    check(
        "",
        "find_objects . -pattern BC0 -ignore_case -object_type inst",
        &["bc0"],
    );
    check("", "find_objects . -pattern BC0 -object_type inst", &[]);
    check(
        "",
        "find_objects . -exact -ignore_case -pattern BC0 -object_type inst",
        &["bc0"],
    );
    // No -object_type: instances, processes, ports and nets, by name.
    check(
        "",
        "find_objects . -pattern *",
        &[
            "a", "bc0", "bc1", "bc2", "bc4", "clk", "d4f", "daf", "e12", "ef", "g[0]", "io",
            "macro", "proc1", "q", "rst", "u1", "u2", "w1", "w2",
        ],
    );
}

#[test]
fn bad_patterns_and_options_are_errors() {
    let m = fails("find_objects . -pattern {a[}\n", "UPF0051");
    assert!(m.contains("`a[`") && m.contains("not closed"), "{m}");
    fails("find_objects . -pattern \"\\{a\"\n", "UPF0051");
    fails("find_objects . -pattern a//b\n", "UPF0051");
    let m = fails("find_objects . -regexp -pattern a/b\n", "UPF0051");
    assert!(m.contains("6.31.2"), "{m}");
    fails("find_objects . -regexp -pattern {(}\n", "UPF0051");
    fails("find_objects . -regexp -pattern {(a)\\1}\n", "UPF0051");
    let m = fails(
        "find_objects . -pattern u1/a -object_type model\n",
        "UPF0051",
    );
    assert!(m.contains("model"), "{m}");
    let m = fails("find_objects .\n", "UPF0035");
    assert!(m.contains("`-pattern`"), "{m}");
    let m = fails("find_objects . -pattern a -direction in\n", "UPF0035");
    assert!(m.contains("`-direction`"), "{m}");
    let m = fails(
        "find_objects . -pattern a -object_type net -direction in\n",
        "UPF0035",
    );
    assert!(m.contains("`-direction`"), "{m}");
    let m = fails("find_objects . -pattern a -object_type bogus\n", "UPF0033");
    assert!(m.contains("`bogus`"), "{m}");
    let m = fails(
        "find_objects . -pattern a -object_type port -direction up\n",
        "UPF0033",
    );
    assert!(m.contains("`up`"), "{m}");
    for (opts, a, b) in [
        ("-regexp -exact", "-regexp", "-exact"),
        ("-non_leaf -leaf_only", "-non_leaf", "-leaf_only"),
        (
            "-traverse_macros -leaf_only",
            "-traverse_macros",
            "-leaf_only",
        ),
        (
            "-traverse_macros -non_leaf",
            "-traverse_macros",
            "-non_leaf",
        ),
        (
            "-traverse_macros -transitive FALSE",
            "-traverse_macros",
            "-transitive FALSE",
        ),
    ] {
        let m = fails(&format!("find_objects . -pattern a {opts}\n"), "UPF0034");
        assert!(m.contains(a) && m.contains(b), "{opts}: {m}");
    }
}

#[test]
fn the_scope_is_dot_or_below_the_current_scope() {
    let m = fails("find_objects /u1 -pattern a\n", "UPF0050");
    assert!(m.contains("`/u1`"), "{m}");
    let m = fails("set_scope u1\nfind_objects .. -pattern a\n", "UPF0050");
    assert!(m.contains("`..`"), "{m}");
    fails("find_objects u1/../u2 -pattern a\n", "UPF0050");
    let m = fails("find_objects nosuch -pattern a\n", "UPF0018");
    assert!(m.contains("/nosuch"), "{m}");
    let m = fails("find_objects a -pattern a\n", "UPF0019");
    assert!(m.contains("`/a`") && m.contains("leaf"), "{m}");
    let m = fails("find_objects u1/inv1 -pattern a\n", "UPF0019");
    assert!(m.contains("`/u1/inv1`"), "{m}");
    // Names come back relative to the current scope, not to the scope searched.
    check(
        "",
        "find_objects u1 -pattern * -object_type inst",
        &["u1/inv1", "u1/s"],
    );
    check(
        "set_scope u1",
        "find_objects . -pattern * -object_type inst",
        &["inv1", "s"],
    );
    check(
        "set_scope u1",
        "find_objects s -pattern q* -object_type inst",
        &["s/q1"],
    );
    check(
        "set_scope u1",
        "find_objects . -pattern q* -transitive",
        &["s/q1"],
    );
    check(
        "",
        "find_objects u1/s -pattern q* -transitive",
        &["u1/s/q1"],
    );
    check(
        "",
        "find_objects u1 -pattern * -object_type port",
        &["u1/p"],
    );
    // A search from a scope the loaded file's instance is the root of.
    let files = [(
        "/upf/u.upf",
        "set r [find_objects . -pattern * -object_type inst]\nif {$r ne [list inv1 s]} { error \"got: $r\" }\n",
    )];
    run_in("load_upf u.upf -scope u1\n", &files, design()).ok();
}

#[test]
fn object_types_directions_and_leaf_options() {
    check(
        "",
        "find_objects . -pattern * -object_type net",
        &["w1", "w2"],
    );
    check(
        "",
        "find_objects . -pattern * -object_type process",
        &["proc1"],
    );
    check(
        "",
        "find_objects . -pattern * -object_type port",
        &["clk", "io", "q", "rst"],
    );
    check(
        "",
        "find_objects . -pattern * -object_type port -direction in",
        &["clk", "rst"],
    );
    check(
        "",
        "find_objects . -pattern * -object_type port -direction out",
        &["q"],
    );
    check(
        "",
        "find_objects . -pattern * -object_type port -direction inout",
        &[],
    );
    check(
        "",
        "find_objects . -pattern * -object_type inst -leaf_only",
        &[
            "a", "bc0", "bc1", "bc2", "bc4", "d4f", "daf", "e12", "ef", "g[0]", "macro",
        ],
    );
    check(
        "",
        "find_objects . -pattern * -object_type inst -non_leaf",
        &["u1", "u2"],
    );
    check(
        "",
        "find_objects . -pattern * -object_type port -non_leaf",
        &["clk", "io", "q", "rst"],
    );
    // Models: the instances of the model whose name matches.
    check("", "find_objects . -pattern INV -object_type model", &["a"]);
    check(
        "",
        "find_objects . -pattern mod_* -object_type model",
        &["macro", "u1", "u2"],
    );
    check(
        "",
        "find_objects . -pattern INV -object_type model -transitive",
        &["a", "u1/inv1"],
    );
    check(
        "",
        "find_objects . -pattern INV -object_type model -leaf_only",
        &["a"],
    );
    check(
        "",
        "find_objects . -pattern mod_a -object_type model -leaf_only",
        &[],
    );
    check(
        "",
        "find_objects . -pattern mod_a -object_type model -non_leaf",
        &["u1", "u2"],
    );
    // Notes: options that have no effect, and the pins of leaf cells.
    let run = run_in(
        "find_objects . -pattern * -object_type net -leaf_only\nfind_objects . -pattern * -object_type port -leaf_only\n",
        &[],
        design(),
    );
    let (_, n) = run.ok();
    assert_eq!(codes(n), ["UPF0052", "UPF0053"], "{n:#?}");
    assert!(n[0].message.contains("`-leaf_only`"), "{}", n[0].message);
    // 6.31: the default types include logic ports, so `-leaf_only` alone raises it as well;
    // a type without ports and `-non_leaf` do not.
    let run = run_in(
        "find_objects . -pattern * -leaf_only\nfind_objects . -pattern * -object_type inst -leaf_only\nfind_objects . -pattern * -non_leaf\n",
        &[],
        design(),
    );
    let (_, n) = run.ok();
    assert_eq!(codes(n), ["UPF0053"], "{n:#?}");
}

#[test]
fn macros_are_leaf_cells_until_traversed() {
    // The hard macro attribute of the design makes the scope a leaf for the search.
    check(
        "",
        "find_objects . -pattern m* -object_type inst -transitive",
        &["macro"],
    );
    check(
        "",
        "find_objects . -pattern m* -object_type inst -traverse_macros",
        &["macro", "macro/in/m1"],
    );
    check(
        "",
        "find_objects macro -pattern * -object_type inst",
        &["macro/in"],
    );
    check("", "find_objects . -pattern m1 -transitive", &[]);
    check(
        "",
        "find_objects . -pattern m1 -traverse_macros",
        &["macro/in/m1"],
    );
}

#[test]
fn supply_ports_come_from_the_file_and_the_library() {
    // The supply pins of leaf cells are supply ports of the instances (8.3.1).
    check(
        "",
        "find_objects . -pattern VDD -object_type supply_port -transitive",
        &["a/VDD", "u1/inv1/VDD", "u1/s/q1/VDD"],
    );
    check(
        "",
        "find_objects . -pattern a/V* -object_type supply_port",
        &["a/VDD", "a/VSS"],
    );
    check(
        "",
        "find_objects . -pattern a/V* -object_type supply_port -non_leaf",
        &[],
    );
    check(
        "",
        "find_objects . -pattern V* -object_type supply_port",
        &[],
    );
    check(
        "",
        "find_objects . -pattern a/V* -object_type supply_port -direction in",
        &[],
    );
    check(
        "",
        "find_objects u1/s -pattern V* -object_type supply_port -transitive",
        &["u1/s/q1/VDD", "u1/s/q1/VNW", "u1/s/q1/VSS"],
    );
    // A port the file made is seen by the next search, with its direction.
    check(
        "create_supply_port vdd_p -direction out\nset_scope u1\ncreate_supply_port gnd_p\nset_scope /",
        "find_objects . -pattern *_p -object_type supply_port -transitive",
        &["vdd_p", "u1/gnd_p"],
    );
    check(
        "create_supply_port vdd_p -direction out\ncreate_supply_port vss_p",
        "find_objects . -pattern v* -object_type supply_port -direction out",
        &["vdd_p"],
    );
    check(
        "create_supply_port vdd_p -direction out\ncreate_supply_port vss_p",
        "find_objects . -pattern v* -object_type supply_port -direction in",
        &["vss_p"],
    );
    check(
        "create_supply_port vdd_p",
        "find_objects . -pattern v* -object_type supply_port -leaf_only",
        &[],
    );
}

#[test]
fn find_objects_sees_a_port_created_earlier_in_the_file() {
    check("", "find_objects . -pattern test_lp -object_type port", &[]);
    check(
        "create_logic_port test_lp -direction out",
        "find_objects . -pattern test_lp -object_type port",
        &["test_lp"],
    );
    check(
        "create_logic_port test_lp -direction out",
        "find_objects . -pattern test_lp -object_type port -direction out",
        &["test_lp"],
    );
    check(
        "create_logic_port test_lp -direction out",
        "find_objects . -pattern test_lp -object_type port -direction in",
        &[],
    );
    // A made port and a port of the design of the same name is one name; nets likewise.
    check(
        "create_logic_port clk\ncreate_logic_net w1\ncreate_logic_net iso_n",
        "find_objects . -pattern {{clk,w1,iso_n}} -object_type net",
        &["iso_n", "w1"],
    );
    check(
        "create_logic_port clk\ncreate_logic_port zz",
        "find_objects . -pattern {{clk,zz}}",
        &["clk", "zz"],
    );
    // In a scope below, by a name relative to the current scope.
    check(
        "set_scope u1\ncreate_logic_port lp\nset_scope /",
        "find_objects u1 -pattern lp -object_type port",
        &["u1/lp"],
    );
    // A made port is a port of its scope, not of the scopes around it.
    check(
        "set_scope u1\ncreate_logic_port lp\nset_scope /",
        "find_objects . -pattern lp -object_type port",
        &[],
    );
    check(
        "set_scope u1\ncreate_logic_port lp\nset_scope /",
        "find_objects . -pattern lp -object_type port -transitive",
        &["u1/lp"],
    );
    // Names the search finds are usable as elements.
    let run = run_in(
        "create_power_domain PD -elements [find_objects . -pattern {{u?,bc0}} -object_type inst]\n",
        &[],
        design(),
    );
    run.ok();
}

#[test]
fn the_result_does_not_depend_on_the_thread_count() {
    use sc_upf::{ReadOpts, read};
    use std::path::PathBuf;
    use std::sync::Arc;
    let text = "create_logic_port lp\nset r [find_objects . -pattern * -transitive]\ncreate_power_domain PD -elements [find_objects . -pattern {u?} -object_type inst]\n";
    let one = |threads: usize| {
        let files = [("/upf/main.upf", text)];
        let (fs, _) = crate::Fs::new(&files);
        let opts = ReadOpts {
            threads,
            ..ReadOpts::default()
        };
        read(
            &[PathBuf::from("/upf/main.upf")],
            Box::new(fs),
            Arc::new(design()),
            &opts,
        )
        .unwrap()
        .0
    };
    assert_eq!(one(1), one(8));
}
