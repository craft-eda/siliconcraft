//! The grammar and the canonical text of a pipeline.
#![allow(clippy::unwrap_used, reason = "test code")]

use sc_api::knob::KnobValue;
use sc_pass::{IrKind, Item, Pipeline};

fn parse(text: &str) -> Pipeline {
    Pipeline::parse(text).unwrap_or_else(|e| panic!("{text}: {} {}", e.column, e.message))
}

fn fails(text: &str) -> (usize, String) {
    let e = Pipeline::parse(text).unwrap_err();
    (e.column, e.message)
}

#[test]
fn a_list_of_passes_parses_with_spaces_and_prints_without() {
    let p = parse(" bit ( hold_constants , regcorr,remove_unread ) ");
    assert_eq!(p.anchor, IrKind::Bit);
    let names: Vec<&str> = p.passes().iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["hold_constants", "regcorr", "remove_unread"]);
    assert_eq!(p.canonical(), "bit(hold_constants,regcorr,remove_unread)");
}

#[test]
fn options_take_every_literal_and_print_sorted_by_name() {
    let p = parse(
        r#"netlist(rewrite{ratio=-0.0, generators=["remap","rematch"], on=true, n=7, label="a\"b"})"#,
    );
    let pass = p.passes()[0];
    assert_eq!(pass.options.len(), 5);
    assert_eq!(
        p.canonical(),
        r#"netlist(rewrite{generators=["remap","rematch"],label="a\"b",n=7,on=true,ratio=0.0})"#
    );
    // The canonical text parses back to itself.
    assert_eq!(parse(&p.canonical()).canonical(), p.canonical());
}

#[test]
fn a_float_prints_exactly_and_an_integer_stays_an_integer() {
    let p = parse("bit(x{a=0.1, b=1e-7, c=2.0, d=3})");
    assert_eq!(p.canonical(), "bit(x{a=0.1,b=1e-7,c=2.0,d=3})");
    let opts = &p.passes()[0].options;
    assert_eq!(opts[2].1, KnobValue::Float(2.0));
    assert_eq!(opts[3].1, KnobValue::Int(3));
}

#[test]
fn the_order_of_passes_and_of_array_items_is_kept() {
    let a = parse(r#"bit(b, a{v=["y","x"]})"#).canonical();
    assert_eq!(a, r#"bit(b,a{v=["y","x"]})"#);
}

#[test]
fn a_nest_holds_a_list_and_flattens_in_order() {
    let p = parse("bit(a, scopes(b{k=4}, c), d)");
    assert!(matches!(&p.items[1], Item::Nest(n) if n.unit == "scopes" && n.items.len() == 2));
    let names: Vec<&str> = p.passes().iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["a", "b", "c", "d"]);
    assert_eq!(p.canonical(), "bit(a,scopes(b{k=4},c),d)");
}

#[test]
fn columns_point_at_the_problem() {
    assert_eq!(fails("bit(").0, 5);
    assert_eq!(
        fails("gate(a)"),
        (
            1,
            "`gate` is not an anchor: word, bit, netlist or placed".to_owned()
        )
    );
    assert_eq!(fails("bit(a b)").0, 7);
    assert_eq!(fails("bit(a{k=})").0, 9);
    assert_eq!(fails("bit(a{k=1,k=2})").0, 11);
    assert_eq!(fails("bit(a) x").0, 8);
    assert_eq!(fails("bit(A)").0, 5);
    assert_eq!(fails("bit()").0, 5);
}

#[test]
fn bad_values_are_refused() {
    for text in [
        "bit(a{k=nan})",
        "bit(a{k=inf})",
        "bit(a{k=1e999})",
        "bit(a{k=99999999999999999999})",
        "bit(a{k=[1]})",
        "bit(a{k=\"open})",
        "bit(a{k=\"\\q\"})",
        "bit(a{k=1,})",
        "bit(a{})",
    ] {
        assert!(Pipeline::parse(text).is_err(), "{text}");
    }
}

#[test]
fn a_column_counts_characters() {
    // `é` is two bytes and one column.
    assert_eq!(fails("bit(a{k=\"é\" x})").0, 13);
}

#[test]
fn a_deep_nest_is_refused_without_exhausting_the_stack() {
    let deep = format!("bit({}x{})", "scopes(".repeat(100_000), ")".repeat(100_000));
    let e = Pipeline::parse(&deep).unwrap_err();
    assert!(e.message.contains("more than 8 levels"), "{}", e.message);
    let ok = format!("bit({}x{})", "scopes(".repeat(8), ")".repeat(8));
    assert!(Pipeline::parse(&ok).is_ok());
}
