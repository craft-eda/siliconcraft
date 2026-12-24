#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::pedantic,
    reason = "tests"
)]

//! Types that slang links to but does not write: the type parameters of a package (IEEE
//! 1800-2023 6.20.3, 26.2) and the types that the body of an interface declares (25.3, 6.18), on
//! the recorded worker output `tests/ast/type_*.json` and the tables of a simulator.

use std::path::PathBuf;

use sc_api::diag::Diagnostic;
use sc_equiv_model::rules::Rules;
use sc_equiv_rtl::codes::EQV0105;
use sc_equiv_rtl::json::read;

use crate::map_stream::table;

#[test]
fn types_of_packages_and_interfaces_match_the_simulator() {
    for t in ["type_pkg_param", "type_iface_body"] {
        assert_eq!(table(t, &Rules::exact()), Ok(24), "{t}");
    }
}

fn text(name: &str) -> String {
    let p = PathBuf::from(crate::manifest_dir()).join(format!("tests/ast/{name}.json"));
    String::from_utf8(std::fs::read(p).unwrap()).unwrap()
}

fn map_err(name: &str, json: &str) -> Vec<Diagnostic> {
    let (ast, _) = read(json.as_bytes()).unwrap_or_else(|d| panic!("{d:?}"));
    sc_equiv_rtl::map::map(&ast, name, None, &Rules::exact()).expect_err(name)
}

/// A name that two packages of the file give two types names none.
#[test]
fn a_package_type_that_two_packages_declare_is_eqv0105() {
    let json = text("type_pkg_param");
    let old = "\"name\": \"type_pkg_b\",\n\"kind\": \"Package\"";
    let new = "\"name\": \"type_pkg_a\",\n\"kind\": \"Package\"";
    assert_eq!(json.matches(old).count(), 1);
    let d = map_err("type_pkg_param", &json.replace(old, new));
    assert_eq!(*d[0].code(), EQV0105, "{d:?}");
    assert!(d[0].message.contains("`type_pkg_a::id_t`"), "{d:?}");
}

/// The body that the instance names decides the type, not the name of the alias: one address that
/// names through instances of two parameter sets use stays unresolved.
#[test]
fn an_alias_with_two_declarations_is_eqv0105() {
    let json = text("type_iface_body");
    let ast = read(json.as_bytes()).unwrap().0;
    let left: Vec<&str> = ast
        .unwritten_links()
        .into_iter()
        .filter(|l| l.contains("type_bus_if."))
        .collect();
    assert!(left.is_empty(), "{left:?}");
    // The addresses of the aliases that the names through ports use.
    let mut addrs: Vec<&str> = json
        .match_indices(" type_bus_if.req_t\"")
        .map(|(i, _)| json[..i].rsplit('"').next().unwrap())
        .filter(|a| !json.contains(&format!("\"addr\": {a},")))
        .collect();
    addrs.sort_unstable();
    addrs.dedup();
    assert!(addrs.len() > 1, "{addrs:?}");
    let first = format!("\"{} type_bus_if.req_t\"", addrs[0]);
    let mut one = json.clone();
    for a in &addrs[1..] {
        one = one.replace(&format!("\"{a} type_bus_if.req_t\""), &first);
    }
    let d = map_err("type_iface_body", &one);
    assert_eq!(*d[0].code(), EQV0105, "{d:?}");
    assert!(d[0].message.contains("`type_bus_if.req_t`"), "{d:?}");
}
