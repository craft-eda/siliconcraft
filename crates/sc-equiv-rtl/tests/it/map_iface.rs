#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::pedantic,
    reason = "tests"
)]

//! Arrays of interface instances and several interface ports of one type (IEEE 1800-2023 23.3.3.5,
//! 25.3, 25.5) on the recorded worker output `tests/ast/iface_*.json`. The oracle is
//! `tests/sim/iface_*.txt`, what a two-state simulator prints for the bench beside it; the array
//! of two dimensions, which the simulator does not read, is checked by hand.

use sc_equiv_model::ir::Dir;
use sc_equiv_model::rules::{Mutation, Rules};
use sc_equiv_rtl::codes::{EQV0104, EQV0105, EQV0113, EQV0135, EQV0160, EQV0162, EQV0163, EQV0165};

use crate::map_array::run_flat;
use crate::map_stream::{ok, refused, table};

#[test]
fn values_match_the_simulator() {
    for t in [
        "iface_arr_sel",
        "iface_arr_port",
        "iface_arr_inst",
        "iface_arr_seq",
        "iface_arr_own",
        "iface_two_ports",
        "iface_params",
        "iface_nested",
        "iface_nested_logic",
    ] {
        assert_eq!(table(t, &Rules::exact()), Ok(24), "{t}");
    }
}

/// The input ports of an interface that are unpacked arrays, of one and of two dimensions: the
/// elements match those of the connection by position from the left (7.6), in the logic of the
/// interface, through a modport and by a downward name.
#[test]
fn array_inputs_of_an_interface_match_the_simulator() {
    let name = "iface_array_input";
    assert_eq!(table(name, &Rules::exact()), Ok(128));
}

/// `m[0][3]` is the leftmost element of `m[0:1][3:2]`. The instance `rw[0]` and the instance
/// `rr[1]` are the leftmost of their arrays, so they take the row `m[0]`, and in the port
/// `r[1:0]` the element `r[1]` is `m[k][3]`. The port `p[1:0][0:1]` has `m[0][3]` at `p[1][0]`.
#[test]
fn an_array_of_two_dimensions_matches_from_the_left() {
    let m = ok("iface_arr_dims", &Rules::exact());
    let got = run_flat(&m, &[("b", "1010011111000001")]);
    // rw[0] drives y[15:8]: the leftmost instance takes the most significant part (23.3.3.5).
    assert_eq!(got["y_rows"], "1010011111000001");
    // rr[1] is the leftmost instance: it reads m[0] and drives y[15:8].
    assert_eq!(got["y_rows_rev"], "1010011111000001");
    assert_eq!(got["y_two"], "0001110001111010");
    // {p[1][0], p[1][1], p[0][0], p[0][1]} is m from left to right; p[0] is the row m[1].
    assert_eq!(got["y_all"], "1010011111000001");
    assert_eq!(got["y_all_row"], "11000001");
}

/// The ports of an array port are named by the declared index, from the left.
#[test]
fn element_ports_are_named_by_the_declared_index() {
    let m = ok("iface_arr_port", &Rules::exact());
    let names = |module: &str| -> Vec<String> {
        m.modules
            .iter()
            .find(|x| x.name == module)
            .unwrap()
            .ports
            .iter()
            .filter(|p| p.dir == Dir::In)
            .map(|p| p.name.to_string())
            .collect()
    };
    assert_eq!(
        names("iface_arr_port_two"),
        [
            "up[1].d[3:0]",
            "up[2].d[3:0]",
            "dn[2].d[3:0]",
            "dn[1].d[3:0]"
        ]
    );
    let top = &m.modules[m.top.index()];
    for n in [
        "up[0].d[3:0]",
        "up[3].d[3:0]",
        "dn[4].d[3:0]",
        "dn[1].d[3:0]",
    ] {
        assert!(
            top.sigs
                .iter()
                .any(|s| s.name.as_ref().is_some_and(|x| x.to_string() == n)),
            "{n}"
        );
    }
}

#[test]
fn forms_outside_the_rules_are_refused() {
    refused(
        "iface_arr_logic",
        &EQV0163,
        "a member of kind `ContinuousAssign`",
    );
    refused(
        "iface_port_in_iface",
        &EQV0162,
        "`b`, which is an interface port",
    );
    refused("iface_modport_expr", &EQV0165, "member `lo`");
    refused("iface_arr_nomp", &EQV0160, "`p` names no modport");
}

/// A name that leaves the module, or that goes into an interface inside the interface of a port,
/// is no signal of the module, also where the module has an instance of the same interface whose
/// body slang links the name to.
#[test]
fn names_that_leave_the_module_are_refused() {
    refused("iface_nested_port", &EQV0113, "the reference `d`");
    refused("iface_upward", &EQV0113, "the reference `d`");
    refused("iface_downward", &EQV0113, "the reference `d`");
}

/// The inner instance of a shared outer interface is not in the file.
#[test]
fn a_nested_instance_of_a_shared_body_is_eqv0105() {
    let d = crate::map_stream::map_with("iface_nested_shared", &Rules::exact()).unwrap_err();
    assert_eq!(*d[0].code(), EQV0105, "{d:?}");
    assert!(d[0].message.contains("link to `n`"), "{}", d[0].message);
}

/// The dimensions of a port come from the file: a huge one is refused before anything is sized
/// by it.
#[test]
fn a_huge_dimension_of_a_port_is_refused() {
    let p = std::path::PathBuf::from(crate::manifest_dir()).join("tests/ast/iface_arr_own.json");
    let text = String::from_utf8(std::fs::read(p).unwrap()).unwrap();
    let old = "\"dims\": [\n\"[0:1]\"\n]";
    assert!(text.contains(old));
    for range in [
        "[0:2000000000]",
        "[-9223372036854775808:9223372036854775807]",
    ] {
        let new = format!("\"dims\": [\n\"{range}\"\n]");
        let (ast, _) = sc_equiv_rtl::json::read(text.replace(old, &new).as_bytes()).unwrap();
        let d = sc_equiv_rtl::map::map(&ast, "iface_arr_own", None, &Rules::exact()).unwrap_err();
        assert_eq!(*d[0].code(), EQV0135, "{d:?}");
        assert!(
            d[0].message.contains("`p` has more than"),
            "{}",
            d[0].message
        );
    }
}

/// A file without the path of a hierarchical name is refused, not read by the link.
#[test]
fn a_name_without_its_path_is_eqv0104() {
    let p = std::path::PathBuf::from(crate::manifest_dir()).join("tests/ast/iface_two_ports.json");
    let text = String::from_utf8(std::fs::read(p).unwrap()).unwrap();
    assert!(text.contains("\"path\": ["));
    let d =
        sc_equiv_rtl::json::read(text.replace("\"path\": [", "\"way\": [").as_bytes()).unwrap_err();
    assert_eq!(*d[0].code(), EQV0104, "{d:?}");
    assert!(d[0].message.contains("member `path`"), "{}", d[0].message);
}

#[test]
fn mutation_iface_array_from_right_is_caught() {
    let rules = Rules::mutated(Mutation::IfaceArrayFromRight);
    let e = table("iface_arr_port", &rules).unwrap_err();
    assert!(e.starts_with("y_up_"), "{e}");
    let e = table("iface_arr_inst", &rules).unwrap_err();
    assert!(e.starts_with("y_same"), "{e}");
}
