//! Tests of `if`, `sizeof_collection` and `add_to_collection`.

use super::eval::{Command, Value, eval_with};
use super::ports::{PortName, PortNames};
use crate::model::{ObjSpec, QueryKind};
use craft_api::diag::Diagnostic;

fn bit(name: &str, bit: Option<i32>) -> PortName {
    PortName::new(name, bit)
}

/// Inputs `clk_i`, `rst_ni`, the 4 bit bus `inputs_i` and the inout `pad`; outputs `q_o` and
/// `pad`.
fn ports() -> PortNames {
    let mut inputs = vec![bit("clk_i", None), bit("rst_ni", None), bit("pad", None)];
    inputs.extend((0..4).map(|i| bit("inputs_i", Some(i))));
    PortNames {
        inputs,
        outputs: vec![bit("q_o", None), bit("pad", None)],
    }
}

fn run(src: &str) -> (Vec<Command>, Vec<Diagnostic>) {
    eval_with(src.as_bytes(), "t.sdc", Some(&ports()))
}

fn run_no_ports(src: &str) -> (Vec<Command>, Vec<Diagnostic>) {
    eval_with(src.as_bytes(), "t.sdc", None)
}

fn codes(d: &[Diagnostic]) -> Vec<&str> {
    d.iter().map(|d| d.code().as_str()).collect()
}

fn names(c: &[Command]) -> Vec<&str> {
    c.iter().map(|c| c.name.value.as_str()).collect()
}

fn text(v: &Value) -> &str {
    match v {
        Value::Str(s) => &s.value,
        other @ Value::Objects(_) => panic!("{other:?}"),
    }
}

/// The patterns of the queries of a collection, in order.
fn patterns(v: &Value) -> Vec<Vec<String>> {
    match v {
        Value::Objects(o) => o
            .value
            .iter()
            .map(|x| match x {
                ObjSpec::Query(q) => q.patterns.clone(),
                ObjSpec::Name { .. } => panic!("{x:?}"),
            })
            .collect(),
        other @ Value::Str(_) => panic!("{other:?}"),
    }
}

fn kinds(v: &Value) -> Vec<QueryKind> {
    match v {
        Value::Objects(o) => o
            .value
            .iter()
            .map(|x| match x {
                ObjSpec::Query(q) => q.kind,
                ObjSpec::Name { .. } => panic!("{x:?}"),
            })
            .collect(),
        other @ Value::Str(_) => panic!("{other:?}"),
    }
}

fn slice<'a>(src: &'a str, d: &Diagnostic) -> &'a str {
    match &d.locations[..] {
        [craft_api::diag::Location::Span { start, end, .. }] => {
            &src[craft_api::diag::text_index(*start)..craft_api::diag::text_index(*end)]
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_true_condition_runs_its_body() {
    let (c, d) = run("if {1} {a} \nb");
    assert!(d.is_empty(), "{d:?}");
    assert_eq!(names(&c), ["a", "b"]);
}

#[test]
fn a_false_condition_skips_its_body() {
    let (c, d) = run("if {0} {a}\nb");
    assert!(d.is_empty(), "{d:?}");
    assert_eq!(names(&c), ["b"]);
}

#[test]
fn else_runs_when_nothing_held() {
    let (c, d) = run("if {0} {a} else {b}\nif {2 > 3} {c} else {d}");
    assert!(d.is_empty(), "{d:?}");
    assert_eq!(names(&c), ["b", "d"]);
}

#[test]
fn elseif_chain_takes_the_first_true_branch() {
    let src =
        "set n 2\nif {$n == 1} {one} elseif {$n == 2} {two} elseif {$n == 2} {again} else {many}";
    let (c, d) = run(src);
    assert!(d.is_empty(), "{d:?}");
    assert_eq!(names(&c), ["two"]);
    let (c, d) = run("set n 9\nif {$n == 1} {one} elseif {$n == 2} {two} else {many}");
    assert!(d.is_empty(), "{d:?}");
    assert_eq!(names(&c), ["many"]);
}

#[test]
fn conditions_after_a_taken_branch_are_not_evaluated() {
    // `$undefined` would be SDC0007 if the second condition were read.
    let (c, d) = run("if {1} {a} elseif {$undefined} {b}");
    assert!(d.is_empty(), "{d:?}");
    assert_eq!(names(&c), ["a"]);
}

#[test]
fn then_keyword_and_implicit_else() {
    let (c, d) = run("if {1} then {a}\nif {0} then {b} {c}");
    assert!(d.is_empty(), "{d:?}");
    assert_eq!(names(&c), ["a", "c"]);
}

#[test]
fn bodies_nest() {
    let src =
        "set a 1\nset b 0\nif {$a} {\n  x\n  if {$b} {y} else {\n    if {$a == 1} {z}\n  }\n  w\n}";
    let (c, d) = run(src);
    assert!(d.is_empty(), "{d:?}");
    assert_eq!(names(&c), ["x", "z", "w"]);
}

#[test]
fn expressions_over_numbers_and_variables() {
    for (cond, holds) in [
        ("1 < 2", true),
        ("2 <= 2", true),
        ("3 > 4", false),
        ("4 >= 5", false),
        ("1 == 1.0", true),
        ("1 != 1", false),
        ("!0", true),
        ("!(1 == 1)", false),
        ("1 && 0", false),
        ("1 && 2", true),
        ("0 || 0", false),
        ("0 || 3", true),
        ("1 + 2 * 3 == 7", true),
        ("(1 + 2) * 3 == 7", false),
        ("1 < 2 == 1", true),
        ("0 || 1 && 0", false),
        ("$x * 2 > 5 && $x < 10", true),
        ("-1 < 0", true),
    ] {
        let src = format!("set x 3\nif {{{cond}}} {{hit}}");
        let (c, d) = run(&src);
        assert!(d.is_empty(), "{cond}: {d:?}");
        assert_eq!(names(&c) == ["hit"], holds, "{cond}");
    }
}

#[test]
fn a_variable_set_in_a_body_stays() {
    let (c, d) = run("if {1} {set v 5}\nx $v");
    assert!(d.is_empty(), "{d:?}");
    assert_eq!(text(&c[0].args[0]), "5");
    let (c, d) = run("set v 1\nif {0} {set v 5}\nx $v");
    assert!(d.is_empty(), "{d:?}");
    assert_eq!(text(&c[0].args[0]), "1");
}

#[test]
fn the_body_of_a_branch_not_taken_is_not_read() {
    // `foreach` is an error where it is read, and not read where the branch is not taken.
    let (c, d) = run("if {0} {foreach a b {c}}\nok");
    assert!(d.is_empty(), "{d:?}");
    assert_eq!(names(&c), ["ok"]);
    // The table refuses `foreach` where the branch is taken.
    let d = crate::read(b"if {1} {foreach a b {c}}", "t.sdc").unwrap_err();
    assert_eq!(codes(&d), ["SDC0002"]);
    assert!(crate::read(b"if {0} {foreach a b {c}}", "t.sdc").is_ok());
}

#[test]
fn if_errors_have_codes_messages_and_spans() {
    let cases: [(&str, &str, &str, &str); 8] = [
        ("if", "SDC0010", "`if` needs a condition", "if"),
        (
            "if {1}",
            "SDC0010",
            "`if` needs a body after the condition",
            "if {1}",
        ),
        (
            "if 1 {a}",
            "SDC0005",
            "the condition of `if` must be in braces",
            "1",
        ),
        (
            "if {1} a",
            "SDC0005",
            "the body of `if` must be in braces",
            "a",
        ),
        ("if {1} {a} else", "SDC0010", "`else` needs a body", "else"),
        (
            "if {1} {a} else {b} {c}",
            "SDC0014",
            "`if` takes nothing after the else body",
            "{c}",
        ),
        (
            "if {1} {a} elseif",
            "SDC0010",
            "`if` needs a condition",
            "if {1} {a} elseif",
        ),
        ("if {abc} {a}", "SDC0008", "`abc` is not a number", "{abc}"),
    ];
    for (src, code, msg, shown) in cases {
        let (c, d) = run(src);
        assert_eq!(codes(&d), [code], "{src}: {d:?}");
        assert_eq!(d[0].message, msg, "{src}");
        assert_eq!(slice(src, &d[0]), shown, "{src}");
        assert!(c.is_empty(), "{src}");
    }
}

#[test]
fn an_unreadable_condition_runs_no_body() {
    let (c, d) = run("if {$nope} {a} else {b}\nok");
    assert_eq!(codes(&d), ["SDC0007"]);
    assert_eq!(names(&c), ["ok"]);
}

#[test]
fn a_condition_cannot_be_an_object() {
    let (_, d) = run("set q [get_ports a]\nif {$q} {x}");
    assert_eq!(codes(&d), ["SDC0008"]);
    assert_eq!(d[0].message, "variable `q` is not a plain decimal number");
    let (_, d) = run("if {[get_ports a]} {x}");
    assert_eq!(codes(&d), ["SDC0008"]);
    assert_eq!(d[0].message, "a condition takes numbers, not objects");
}

#[test]
fn if_nesting_is_limited() {
    let depth = crate::MAX_DEPTH + 1;
    let mut src = String::new();
    for _ in 0..depth {
        src.push_str("if {1} {");
    }
    src.push_str("deep");
    src.push_str(&"}".repeat(depth));
    let (c, d) = run(&src);
    assert!(codes(&d).contains(&"SDC0009"), "{d:?}");
    assert_eq!(names(&c), Vec::<&str>::new());
    // One level fewer than the limit reads.
    let ok = depth - 2;
    let mut src = String::new();
    for _ in 0..ok {
        src.push_str("if {1} {");
    }
    src.push_str("deep");
    src.push_str(&"}".repeat(ok));
    let (c, d) = run(&src);
    assert!(d.is_empty(), "{d:?}");
    assert_eq!(names(&c), ["deep"]);
}

#[test]
fn sizeof_counts_port_bits() {
    let src = "x [sizeof_collection [get_ports inputs_i]] [sizeof_collection [get_ports {inputs_i[2]}]] \
               [sizeof_collection [get_ports *]] [sizeof_collection [get_ports {clk_i q_o}]] \
               [sizeof_collection [get_ports -quiet nothing]] [sizeof_collection [get_ports pad]] \
               [sizeof_collection [get_ports {inputs_i[?]}]] [sizeof_collection [get_ports {inputs_i[*]}]]";
    let (c, d) = run(src);
    assert_eq!(codes(&d), ["SDC0003"], "{d:?}");
    let sizes: Vec<&str> = c[0].args.iter().map(text).collect();
    // The name of a vector names all its bits: 4; one bit: 1; 3 + 4 + 2 - 1 distinct (pad is
    // in both lists): 8; 2; 0; 1; 4; 4.
    assert_eq!(sizes, ["4", "1", "8", "2", "0", "1", "4", "4"]);
}

#[test]
fn sizeof_counts_all_inputs_and_outputs() {
    let (c, d) = run("x [sizeof_collection [all_inputs]] [sizeof_collection [all_outputs]]");
    assert!(d.is_empty(), "{d:?}");
    assert_eq!(text(&c[0].args[0]), "7");
    assert_eq!(text(&c[0].args[1]), "2");
}

#[test]
fn sizeof_of_a_variable_and_of_a_sum() {
    let src = "set a [get_ports clk_i]\nset b [add_to_collection $a [get_ports {inputs_i[*]}]]\nx [sizeof_collection $b]";
    let (c, d) = run(src);
    assert!(d.is_empty(), "{d:?}");
    assert_eq!(text(&c[0].args[0]), "5");
}

#[test]
fn sizeof_in_a_condition_decides_the_branch() {
    let src = "set d [get_ports -quiet cluster_inputs_i]\nif {[sizeof_collection $d] == 0} {\n  set d [get_ports inputs_i]\n}\nuse $d";
    let (c, d) = run(src);
    assert_eq!(codes(&d), ["SDC0003"], "{d:?}");
    assert_eq!(patterns(&c[0].args[0]), [["inputs_i"]]);
    let src = "set d [get_ports -quiet clk_i]\nif {[sizeof_collection $d] == 0} {\n  set d [get_ports inputs_i]\n}\nuse $d";
    let (c, _) = run(src);
    assert_eq!(patterns(&c[0].args[0]), [["clk_i"]]);
}

#[test]
fn sizeof_errors_have_codes_and_messages() {
    let cases: [(&str, &str, &str); 9] = [
        (
            "x [sizeof_collection]",
            "SDC0010",
            "`sizeof_collection` needs a collection",
        ),
        (
            "x [sizeof_collection [get_ports a] [get_ports b]]",
            "SDC0014",
            "`sizeof_collection` takes one collection",
        ),
        (
            "x [sizeof_collection abc]",
            "SDC0005",
            "`sizeof_collection` takes a collection (an object query), not text",
        ),
        (
            "x [sizeof_collection [get_cells a]]",
            "SDC0018",
            "the size of a collection of cells, pins, nets, clocks or registers is not known when the file is read",
        ),
        (
            "x [sizeof_collection [get_ports -regexp {a.*}]]",
            "SDC0018",
            "the size of a `get_ports` collection with `-regexp`, `-nocase` or `-hierarchical` is not known when the file is read",
        ),
        (
            "x [sizeof_collection [get_ports -nocase {A}]]",
            "SDC0018",
            "the size of a `get_ports` collection with `-regexp`, `-nocase` or `-hierarchical` is not known when the file is read",
        ),
        (
            "x [sizeof_collection [list [get_ports clk_i] [get_ports {clk_*}]]]",
            "SDC0018",
            "two parts of the collection name the same port, so its size depends on how duplicates are counted",
        ),
        (
            "x [sizeof_collection [get_clocks clk]]",
            "SDC0018",
            "the size of a collection of cells, pins, nets, clocks or registers is not known when the file is read",
        ),
        (
            "x [sizeof_collection [add_to_collection [get_ports clk_i] [all_inputs]]]",
            "SDC0018",
            "two parts of the collection name the same port, so its size depends on how duplicates are counted",
        ),
    ];
    for (src, code, msg) in cases {
        let (c, d) = run(src);
        let errs: Vec<&Diagnostic> = d
            .iter()
            .filter(|d| d.code().as_str() != "SDC0003")
            .collect();
        assert_eq!(errs.len(), 1, "{src}: {d:?}");
        assert_eq!(errs[0].code().as_str(), code, "{src}");
        assert_eq!(errs[0].message, msg, "{src}");
        assert!(c.is_empty(), "{src}");
    }
}

#[test]
fn sizeof_without_a_port_list_is_refused() {
    let src = "x [sizeof_collection [get_ports a]]";
    let (_, d) = run_no_ports(src);
    assert_eq!(codes(&d), ["SDC0018"]);
    assert_eq!(
        d[0].message,
        "the size of a `get_ports` collection depends on the design, and the reader has no port list"
    );
    assert_eq!(slice(src, &d[0]), "[sizeof_collection [get_ports a]]");
}

#[test]
fn the_matching_budget_is_limited() {
    let bits: Vec<PortName> = (0..200_000).map(|i| bit("p", Some(i))).collect();
    let big = PortNames {
        inputs: bits,
        outputs: Vec::new(),
    };
    // A pattern that backtracks on every bit; many uses spend the budget.
    let mut src = String::from("set n 0\n");
    for _ in 0..40 {
        src.push_str("set n [sizeof_collection [get_ports {*****************************x}]]\n");
    }
    let (_, d) = eval_with(src.as_bytes(), "t.sdc", Some(&big));
    assert!(
        d.iter().any(|d| d.code().as_str() == "SDC0009"
            && d.message == "port names were matched more often than the reader allows"),
        "{d:?}"
    );
}

#[test]
fn add_to_collection_joins_in_order() {
    let src = "set a [get_ports clk_i]\nset b [add_to_collection $a [get_ports rst_ni]]\nx [add_to_collection $b [all_outputs]]";
    let (c, d) = run(src);
    assert!(d.is_empty(), "{d:?}");
    assert_eq!(
        patterns(&c[0].args[0]),
        [vec!["clk_i".to_owned()], vec!["rst_ni".to_owned()], vec![]]
    );
    assert_eq!(
        kinds(&c[0].args[0]),
        [QueryKind::Ports, QueryKind::Ports, QueryKind::AllOutputs]
    );
    // `a` is unchanged.
    let (c, _) =
        run("set a [get_ports clk_i]\nset b [add_to_collection $a [get_ports rst_ni]]\nx $a");
    assert_eq!(patterns(&c[0].args[0]), [["clk_i"]]);
}

#[test]
fn add_to_collection_keeps_repeats_unless_unique() {
    let src = "set a [get_ports clk_i]\nx [add_to_collection $a [get_ports clk_i]]\ny [add_to_collection -unique $a [get_ports clk_i]]\nz [add_to_collection $a [get_ports clk_i] -unique]";
    let (c, d) = run(src);
    assert!(d.is_empty(), "{d:?}");
    assert_eq!(patterns(&c[0].args[0]).len(), 2);
    assert_eq!(patterns(&c[1].args[0]), [["clk_i"]]);
    assert_eq!(patterns(&c[2].args[0]), [["clk_i"]]);
}

#[test]
fn unique_compares_the_query_not_its_place() {
    // The same query written twice is one; a different pattern or flag is another.
    let src = "x [add_to_collection -unique [get_ports a] [get_ports a]]\ny [add_to_collection -unique [get_ports a] [get_ports b]]\nz [add_to_collection -unique [get_ports a] [get_cells a]]";
    let (c, d) = run(src);
    assert!(d.is_empty(), "{d:?}");
    assert_eq!(patterns(&c[0].args[0]).len(), 1);
    assert_eq!(patterns(&c[1].args[0]).len(), 2);
    assert_eq!(patterns(&c[2].args[0]).len(), 2);
}

#[test]
fn add_to_collection_errors_have_codes_and_messages() {
    let cases: [(&str, &str, &str, &str); 6] = [
        (
            "x [add_to_collection [get_ports a]]",
            "SDC0010",
            "`add_to_collection` needs two collections",
            "[add_to_collection [get_ports a]]",
        ),
        (
            "x [add_to_collection [get_ports a] [get_ports b] [get_ports c]]",
            "SDC0014",
            "`add_to_collection` takes two collections",
            "[get_ports c]",
        ),
        (
            "x [add_to_collection [get_ports a] b]",
            "SDC0005",
            "`add_to_collection` takes collections (object queries), not text",
            "b",
        ),
        (
            "x [add_to_collection -bogus [get_ports a] [get_ports b]]",
            "SDC0006",
            "unknown option `-bogus` of `add_to_collection`",
            "-bogus",
        ),
        (
            "x [add_to_collection -unique -unique [get_ports a] [get_ports b]]",
            "SDC0014",
            "`-unique` is given twice",
            "-unique",
        ),
        (
            "add_to_collection [get_ports a] [get_ports b]",
            "SDC0002",
            "`add_to_collection` is only allowed inside brackets",
            "add_to_collection",
        ),
    ];
    for (src, code, msg, shown) in cases {
        let (c, d) = run(src);
        assert_eq!(codes(&d), [code], "{src}: {d:?}");
        assert_eq!(d[0].message, msg, "{src}");
        assert!(
            slice(src, &d[0]).ends_with(shown) || slice(src, &d[0]) == shown,
            "{src}"
        );
        assert!(c.is_empty(), "{src}");
    }
}

#[test]
fn sizeof_at_the_top_level_is_refused() {
    let (_, d) = run("sizeof_collection [get_ports a]");
    assert_eq!(codes(&d), ["SDC0002"]);
    assert_eq!(
        d[0].message,
        "`sizeof_collection` is only allowed inside brackets"
    );
}

#[test]
fn other_tcl_in_brackets_is_still_refused() {
    let (_, d) = run("x [lindex {a b} 0]");
    assert_eq!(codes(&d), ["SDC0013"]);
    assert_eq!(
        d[0].message,
        "`lindex` is not allowed in brackets; only object queries, `list`, `expr`, \
         `sizeof_collection` and `add_to_collection` are"
    );
}

#[test]
fn the_package_constraint_file_of_a_cluster_reads() {
    let src = "set clk_name clk
set clk_port_name clk_i
set clk_period 2000

create_clock -name $clk_name -period $clk_period [get_ports $clk_port_name]

set data_inputs [get_ports -quiet cluster_inputs_i]
if {[sizeof_collection $data_inputs] == 0} {
  set data_inputs [get_ports inputs_i]
}

set non_clock_inputs [get_ports {
  rst_ni
}]
set non_clock_inputs [add_to_collection $non_clock_inputs $data_inputs]

set_input_delay 100 -clock $clk_name $data_inputs
set_driving_cell -lib_cell INVx1_ASAP7_75t_R -pin Y $non_clock_inputs
";
    let (c, d) = run(src);
    assert_eq!(codes(&d), ["SDC0003"], "{d:?}");
    assert_eq!(
        names(&c),
        ["create_clock", "set_input_delay", "set_driving_cell"]
    );
    assert_eq!(patterns(&c[1].args[3]), [["inputs_i"]]);
    assert_eq!(
        patterns(&c[2].args[4]),
        [vec!["rst_ni".to_owned()], vec!["inputs_i".to_owned()]]
    );
}

#[test]
fn every_spelling_of_if_is_the_if_command() {
    for src in [
        "\"if\" {1} {a}",
        "{if} {1} {a}",
        "\\if {1} {a}",
        "set c if\n$c {1} {a}",
        "set c i\nset d f\n${c}$d {1} {a}",
        "if {1} {a}",
    ] {
        let (c, d) = run(src);
        assert!(d.is_empty(), "{src}: {d:?}");
        assert_eq!(names(&c), ["a"], "{src}");
        // And through the reader: no panic, `a` is an unknown command.
        let e = crate::read(src.as_bytes(), "t.sdc").unwrap_err();
        assert_eq!(e.len(), 1, "{src}");
        assert_eq!(e[0].code().as_str(), "SDC0004", "{src}");
    }
    // The keywords are words too.
    let (c, d) = run("if {0} {a} \"elseif\" {1} {b} {else} {c}");
    assert!(d.is_empty(), "{d:?}");
    assert_eq!(names(&c), ["b"]);
    let (c, d) = run("set e else\nif {0} {a} $e {c}");
    assert!(d.is_empty(), "{d:?}");
    assert_eq!(names(&c), ["c"]);
    // A spelled-out `if` has the errors of the plain one.
    let (_, d) = run("set c if\n$c");
    assert_eq!(codes(&d), ["SDC0010"]);
    let (_, d) = run("\"if\" 1 {a}");
    assert_eq!(codes(&d), ["SDC0005"]);
    // A first word that is an object is no command name.
    let (_, d) = run("[get_ports a] {1} {a}");
    assert_eq!(codes(&d), ["SDC0005"]);
}

#[test]
fn the_side_of_and_or_that_is_not_needed_is_not_read() {
    for (cond, hit) in [
        ("0 && [sizeof_collection [get_cells x]]", false),
        ("1 || [sizeof_collection [get_cells x]]", true),
        ("0 && $undefined", false),
        ("1 || $undefined", true),
        ("0 && 1/0", false),
        ("1 || 1/0 > 1", true),
        (
            "0 && (1 || $undefined) && [sizeof_collection [get_cells x]]",
            false,
        ),
    ] {
        let (c, d) = run(&format!("if {{{cond}}} {{hit}}"));
        assert!(d.is_empty(), "{cond}: {d:?}");
        assert_eq!(names(&c) == ["hit"], hit, "{cond}");
    }
    let (c, d) = run("set n 0\nif {$n != 0 && 10/$n > 1} {hit}");
    assert!(d.is_empty(), "{d:?}");
    assert_eq!(names(&c), Vec::<&str>::new());
    let (c, d) = run("set n 5\nif {$n != 0 && 10/$n > 1} {hit}");
    assert!(d.is_empty(), "{d:?}");
    assert_eq!(names(&c), ["hit"]);
}

#[test]
fn the_side_that_is_needed_is_read() {
    let (_, d) = run("if {1 && [sizeof_collection [get_cells x]] == 0} {hit}");
    assert_eq!(codes(&d), ["SDC0018"]);
    let (_, d) = run("if {1 && $undefined} {hit}");
    assert_eq!(codes(&d), ["SDC0007"]);
    let (_, d) = run("if {0 || 1/0} {hit}");
    assert_eq!(codes(&d), ["SDC0008"]);
    assert_eq!(d[0].message, "division by zero");
}

#[test]
fn the_side_that_is_not_read_is_still_parsed() {
    for cond in [
        "0 && (1 +",
        "1 || ",
        "0 && 1 $",
        "0 && [get_ports",
        "0 && )",
    ] {
        let (_, d) = run(&format!("if {{{cond}}} {{hit}}"));
        assert!(!d.is_empty(), "{cond}");
        assert!(
            d.iter()
                .all(|d| d.severity() == craft_api::diag::Severity::Error),
            "{cond}: {d:?}"
        );
    }
}

#[test]
fn a_variable_is_one_operand_and_is_not_substituted_again() {
    // `$a` is the text `$b`, which is no number: an error, not `5` and not a string compare.
    for cond in ["$a != 5", "$a == 5", "$a < 5"] {
        let (_, d) = run(&format!("set a {{$b}}\nset b 5\nif {{{cond}}} {{hit}}"));
        assert_eq!(codes(&d), ["SDC0008"], "{cond}");
        assert_eq!(
            d[0].message, "variable `a` is not a plain decimal number",
            "{cond}"
        );
    }
    // Text that looks like an expression is one operand, not an expression.
    let (_, d) = run("set n \"1 || 1\"\nif {$n} {hit}");
    assert_eq!(codes(&d), ["SDC0008"]);
    assert_eq!(d[0].message, "variable `n` is not a plain decimal number");
    let (_, d) = run("set n \"1 || 1\"\nif {$n && 1} {hit}");
    assert_eq!(codes(&d), ["SDC0008"]);
    // A string is not used in arithmetic or as a truth value (two strings do compare:
    // `strings_compare_with_eq_and_ne_and_between_strings_with_the_equal_signs`).
    for cond in ["$s + 1 > 0", "!$s", "$s && 1"] {
        let (_, d) = run(&format!("set s abc\nset t abd\nif {{{cond}}} {{hit}}"));
        assert_eq!(codes(&d), ["SDC0008"], "{cond}");
        assert!(
            d[0].message.ends_with("is not a plain decimal number"),
            "{cond}: {}",
            d[0].message
        );
    }
    // The words of Tcl's boolean type are not read either.
    for word in ["yes", "true", "on", "YES", "no", " yes"] {
        let (_, d) = run(&format!("set s {{{word}}}\nif {{$s}} {{hit}}"));
        assert_eq!(codes(&d), ["SDC0008"], "{word}");
    }
}

#[test]
fn forms_that_tcl_reads_as_numbers_are_refused_not_compared_as_strings() {
    for value in [
        "0x10", "0X1f", "0o7", "0b1", "0d10", "Inf", "-inf", "NaN", "nan", "1_000", "1e", "1.2.3",
        "--5", "5-", "",
    ] {
        let (_, d) = run(&format!("set a {{{value}}}\nif {{$a == 16}} {{hit}}"));
        assert_eq!(codes(&d), ["SDC0008"], "{value:?}");
        assert_eq!(
            d[0].message, "variable `a` is not a plain decimal number",
            "{value:?}"
        );
    }
    // A value longer than the limit is refused, not read as a string.
    let long = "1".repeat(65);
    let (_, d) = run(&format!("set a {long}\nif {{$a == 1}} {{hit}}"));
    assert_eq!(codes(&d), ["SDC0008"]);
    assert_eq!(d[0].message, "variable `a` is not a plain decimal number");
    // A bracket result has the same rule.
    let (_, d) = run("if {[list 0x10] == 16} {hit}");
    assert_eq!(codes(&d), ["SDC0008"]);
    assert_eq!(d[0].message, "`0x10` is not a plain decimal number");
    // The plain decimal forms are numbers, also with ASCII white space around them.
    for (value, cond) in [
        ("16", "$a == 16"),
        ("+16", "$a == 16"),
        ("-16", "$a == -16"),
        (" 16 ", "$a == 16"),
        ("16.", "$a == 16"),
        (".5", "$a == 0.5"),
        ("1.6e1", "$a == 16"),
        ("1.6E+1", "$a == 16"),
        ("0", "!$a"),
        ("0.0", "!$a"),
    ] {
        let (c, d) = run(&format!("set a {{{value}}}\nif {{{cond}}} {{hit}}"));
        assert!(d.is_empty(), "{value:?}: {d:?}");
        assert_eq!(names(&c), ["hit"], "{value:?}");
    }
}

#[test]
fn a_dead_operand_is_not_checked_as_a_number() {
    let (c, d) = run("set a 0x10\nif {0 && $a == 16} {hit}\nok");
    assert!(d.is_empty(), "{d:?}");
    assert_eq!(names(&c), ["ok"]);
}

#[test]
fn an_operand_is_not_glued_to_text() {
    let (_, d) = run("set w 2\nif {1$w == 12} {hit}");
    assert_eq!(codes(&d), ["SDC0008"]);
    assert_eq!(
        d[0].message,
        "`$w == 12` is not part of a numeric expression"
    );
    let (_, d) = run("set w 2\nif {$w$w == 22} {hit}");
    assert_eq!(codes(&d), ["SDC0008"]);
}

#[test]
fn integers_with_a_leading_zero_are_octal_in_tcl_and_refused() {
    for src in [
        "if {010 == 8} {hit}",
        "set o 08\nif {$o == 8} {hit}",
        "if {-007 < 0} {hit}",
    ] {
        let (_, d) = run(src);
        assert_eq!(codes(&d), ["SDC0008"], "{src}");
        assert!(d[0].message.contains("leading zero"), "{}", d[0].message);
    }
    let (c, d) = run("if {0 == 0.0 && 0.5 < 1 && 10 > 9} {hit}");
    assert!(d.is_empty(), "{d:?}");
    assert_eq!(names(&c), ["hit"]);
}

#[test]
fn a_condition_continues_over_a_backslash_newline() {
    let (c, d) = run("if {1 \\\n && 1} {hit}");
    assert!(d.is_empty(), "{d:?}");
    assert_eq!(names(&c), ["hit"]);
}

#[test]
fn a_vector_name_names_every_bit_and_nothing_else() {
    let ports = PortNames {
        inputs: vec![
            // The scalar `data` is not a bit of the vector `data_i`, and `d` is a prefix of both.
            PortName::new("data", None),
            PortName::new("d", None),
            PortName::new("data_i", Some(0)),
            PortName::new("data_i", Some(1)),
            PortName::new("data_i", Some(2)),
            PortName::new("v", Some(0)),
        ],
        outputs: vec![PortName::new("q", None)],
    };
    let size = |pattern: &str| -> String {
        let src = format!("x [sizeof_collection [get_ports -quiet {{{pattern}}}]]");
        let (c, d) = eval_with(src.as_bytes(), "t.sdc", Some(&ports));
        assert!(
            d.iter().all(|d| d.code().as_str() == "SDC0003"),
            "{pattern}: {d:?}"
        );
        text(&c[0].args[0]).to_owned()
    };
    // The vector name: all three bits. The scalar of the other name: itself.
    assert_eq!(size("data_i"), "3");
    assert_eq!(size("data"), "1");
    assert_eq!(size("d"), "1");
    assert_eq!(size("v"), "1");
    // A bit name and the wildcards are as before, and a bit that matches by both names is one.
    assert_eq!(size("data_i[1]"), "1");
    assert_eq!(size("data_i[?]"), "3");
    assert_eq!(size("data_i*"), "3");
    assert_eq!(size("data*"), "4");
    assert_eq!(size("d*"), "5");
    assert_eq!(size("*"), "7");
    assert_eq!(size("data_i[5]"), "0");
    assert_eq!(size("data_"), "0");
    assert_eq!(size("da"), "0");
    // Two patterns for the same bits count them once.
    assert_eq!(size("data_i data_i[0]"), "3");
}

/// Which of the bodies of `if {cond} {hit} else {miss}` runs, after `setup`.
fn branch(setup: &str, cond: &str) -> (Vec<String>, Vec<Diagnostic>) {
    let (c, d) = run(&format!("{setup}\nif {{{cond}}} {{hit}} else {{miss}}"));
    (names(&c).iter().map(|s| (*s).to_owned()).collect(), d)
}

#[test]
fn strings_compare_with_eq_and_ne_and_between_strings_with_the_equal_signs() {
    // The tool name of a flow: the text of a variable against a quoted word.
    let setup = "set tool tool_a\nset none \"\"\nset off 0";
    for (cond, hit) in [
        ("$tool eq \"tool_a\"", true),
        ("$tool eq \"tool_b\"", false),
        ("$tool ne \"tool_b\"", true),
        ("$tool ne \"tool_a\"", false),
        ("$tool eq {tool_a}", true),
        ("$tool == \"tool_a\"", true),
        ("$tool != \"tool_a\"", false),
        ("$none != \"\"", false),
        ("$none == \"\"", true),
        ("$tool != \"\"", true),
        ("$tool eq \"tool_b\" || $tool eq \"tool_a\"", true),
        ("$tool eq \"tool_b\" && $tool eq \"tool_a\"", false),
        ("!$off", true),
        ("!($tool eq \"tool_a\")", false),
        ("\"a\" < \"b\"", true),
        ("\"b\" < \"a\"", false),
        // A number is text too: `eq` compares the text of the number.
        ("$off eq \"0\"", true),
        ("5 eq \"5\"", true),
    ] {
        let (ran, d) = branch(setup, cond);
        assert!(d.is_empty(), "{cond}: {d:?}");
        assert_eq!(ran, [if hit { "hit" } else { "miss" }], "{cond}");
    }
}

#[test]
fn a_string_is_no_number_and_a_number_is_not_compared_with_a_string_by_the_equal_signs() {
    let setup = "set tool tool_a";
    for cond in [
        "$tool + 1 == 1",
        "$tool",
        "!$tool",
        "$tool == 5",
        "5 != $tool",
        "$tool < 5",
        "-$tool == 1",
    ] {
        let (ran, d) = branch(setup, cond);
        assert_eq!(codes(&d), ["SDC0008"], "{cond}: {d:?}");
        assert_eq!(
            d[0].message, "variable `tool` is not a plain decimal number",
            "{cond}"
        );
        assert!(ran.is_empty(), "{cond}");
    }
    // A word that is no number and no string of a variable or a quote has no meaning.
    let (_, d) = branch(setup, "$tool eq tool_a");
    assert_eq!(codes(&d), ["SDC0008"]);
    assert_eq!(d[0].message, "`tool_a` is not a number");
    // A quoted word with a substitution is not read.
    let (_, d) = branch(setup, "$tool eq \"$tool\"");
    assert_eq!(codes(&d), ["SDC0008"]);
    assert_eq!(
        d[0].message,
        "a quoted word in an expression holds no `$`, `[` or backslash"
    );
    // The forms Tcl reads as numbers that this reader does not stay errors.
    let (_, d) = branch("set h 0x10", "$h == 16");
    assert_eq!(codes(&d), ["SDC0008"]);
    assert_eq!(d[0].message, "variable `h` is not a plain decimal number");
}
