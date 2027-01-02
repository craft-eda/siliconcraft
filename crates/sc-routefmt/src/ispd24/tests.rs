#![allow(clippy::unwrap_used, reason = "test code")]

use super::{
    AccessPoint, IGR0201, IGR0202, IGR0301, IGR0302, IGR0303, IGR0401, IGR0402, RouteNet, Segment,
    WRITTEN, read_nets, read_resources, read_route, write_route,
};

/// A grid of 3 by 2 cells with two layers, in the form of appendix A of the contest paper.
const CAP: &str = "2 3 2\n0.5 2 0 1.5\n100 250\n175\nmetal1 0 0.07\n10 10 10\n10 10 10\n\
metal2 1 0.0725\n9.5 0 7\n3 4.25 5\n";

/// Two nets in the form of appendix B; the second name holds brackets, as bus bits do.
const NET: &str = "Net0\n(\n[(0, 0, 0)]\n[(0, 2, 1), (1, 2, 1)]\n)\nbus[3]\n(\n[(1, 1, 0)]\n)\n";

/// The solution of section 2 of the contest paper.
const ROUTE: &str = "Net0\n(\n0 0 0 0 0 1\n0 0 1 0 2 1\n0 2 1 0 2 2\n0 2 2 3 2 2\n3 2 1 3 2 2\n\
3 2 1 3 3 1\n3 3 0 3 3 1\n)\n";

type Found = Vec<(String, String)>;

fn found(d: Vec<craft_api::diag::Diagnostic>) -> Found {
    d.into_iter()
        .map(|d| (d.code().as_str().to_owned(), d.message))
        .collect()
}

fn cap_err(text: &str) -> Found {
    found(read_resources(text, "c").unwrap_err())
}

fn net_err(text: &str) -> Found {
    found(read_nets(text, "n", 2, 3, 2).unwrap_err())
}

fn route_err(text: &str) -> Found {
    found(read_route(text, "r").unwrap_err())
}

fn one(code: &craft_api::diag::Code, msg: &str) -> Found {
    vec![(code.as_str().to_owned(), msg.to_owned())]
}

#[test]
fn the_resources_are_read_in_file_order() {
    let (r, notes) = read_resources(CAP, "c").unwrap();
    assert_eq!(notes.len(), 0);
    assert_eq!((r.size_x, r.size_y, r.layers.len()), (3, 2, 2));
    assert_eq!((r.unit_length_wire_cost, r.unit_via_cost), (0.5, 2.0));
    assert_eq!(r.overflow_weight, [0.0, 1.5]);
    assert_eq!(r.horizontal_edge_length, [100, 250]);
    assert_eq!(r.vertical_edge_length, [175]);
    assert_eq!((r.layers[0].name, r.layers[0].vertical), ("metal1", false));
    assert_eq!((r.layers[1].name, r.layers[1].vertical), ("metal2", true));
    assert_eq!(r.layers[1].min_length, 0.0725);
    // A row is one y; x runs within it.
    assert_eq!(r.capacity_at(1, 0, 0), 9.5);
    assert_eq!(r.capacity_at(1, 2, 0), 7.0);
    assert_eq!(r.capacity_at(1, 1, 1), 4.25);
    assert_eq!(r.capacity_at(0, 2, 1), 10.0);
    assert_eq!(r.capacity.len(), 12);
}

#[test]
fn blank_lines_and_line_endings_do_not_matter() {
    let spaced = CAP.replace('\n', "\r\n\r\n");
    assert_eq!(
        read_resources(&spaced, "c").unwrap().0,
        read_resources(CAP, "c").unwrap().0
    );
}

#[test]
fn a_grid_of_one_cell_along_an_axis_has_no_line_of_lengths() {
    let (r, _) = read_resources("1 1 2\n1 1 1\n40\nm 1 0\n5\n6\n", "c").unwrap();
    assert_eq!(r.horizontal_edge_length, [0_u32; 0]);
    assert_eq!(r.vertical_edge_length, [40]);
    assert_eq!(r.capacity, [5.0, 6.0]);
}

#[test]
fn resource_lines_of_another_form_are_errors() {
    assert_eq!(
        cap_err("2 3\n"),
        one(&IGR0201, "expected `layers x_size y_size`, found `2 3`")
    );
    assert_eq!(
        cap_err(""),
        one(&IGR0201, "the file ends before the dimensions")
    );
    assert_eq!(
        cap_err(&CAP.replace("0.5 2 0 1.5", "0.5 -2 0 1.5")),
        one(
            &IGR0201,
            "expected the wire cost, the via cost and the overflow weights, found `0.5 -2 0 1.5`"
        )
    );
    assert_eq!(
        cap_err(&CAP.replace("100 250", "100 2.5")),
        one(
            &IGR0201,
            "expected the lengths of the horizontal edges, found `100 2.5`"
        )
    );
    assert_eq!(
        cap_err(&CAP.replace("metal2 1 0.0725", "metal2 1")),
        one(
            &IGR0201,
            "expected `name direction minimum_length` of layer 1, found `metal2 1`"
        )
    );
    assert_eq!(
        cap_err(&CAP.replace("4.25", "inf")),
        one(
            &IGR0201,
            "`inf` in row 1 of layer `metal2` is not a capacity"
        )
    );
    assert_eq!(
        cap_err(&CAP.replace("3 4.25 5\n", "")),
        one(&IGR0201, "the file ends before row 1 of layer `metal2`")
    );
    assert_eq!(
        cap_err(&format!("{CAP}1 2 3\n")),
        one(&IGR0201, "`1 2 3` follows the last layer")
    );
}

#[test]
fn resource_values_out_of_range_are_errors() {
    assert_eq!(
        cap_err("0 3 2\n"),
        one(&IGR0202, "0 layers is not between 1 and 255")
    );
    assert_eq!(
        cap_err("2 65536 2\n"),
        one(
            &IGR0202,
            "the grid 65536 x 2 is not between 1 and 65535 cells per axis"
        )
    );
    assert_eq!(
        cap_err(&CAP.replace("0.5 2 0 1.5", "0.5 2 0")),
        one(
            &IGR0202,
            "the weights line has 1 overflow weights for 2 layers"
        )
    );
    assert_eq!(
        cap_err(&CAP.replace("100 250", "100 250 300")),
        one(
            &IGR0202,
            "3 lengths of horizontal edges for 3 cells; 2 are due"
        )
    );
    assert_eq!(
        cap_err(&CAP.replace("100 250", "2147483647 1")),
        one(&IGR0202, "the horizontal edges reach beyond 2^31 units")
    );
    assert_eq!(
        cap_err(&CAP.replace("metal2 1", "metal2 2")),
        one(
            &IGR0202,
            "the direction 2 of layer `metal2` is neither 0 (horizontal) nor 1 (vertical)"
        )
    );
    assert_eq!(
        cap_err(&CAP.replace("9.5 0 7", "9.5 0")),
        one(
            &IGR0202,
            "row 0 of layer `metal2` has 2 capacities for 3 cells"
        )
    );
}

#[test]
fn a_long_line_is_cut_in_the_message() {
    let row = "1 ".repeat(60);
    let e = cap_err(&format!("{row}\n"));
    assert_eq!(e[0].0, "IGR0201");
    assert_eq!(
        e[0].1,
        format!(
            "expected `layers x_size y_size`, found `{}...`",
            "1 ".repeat(20)
        )
    );
}

#[test]
fn the_nets_are_read_with_their_access_points() {
    let (n, notes) = read_nets(NET, "n", 2, 3, 2).unwrap();
    assert_eq!(notes.len(), 0);
    assert_eq!(n.nets.len(), 2);
    assert_eq!((n.nets[0].name, n.nets[0].pins.clone()), ("Net0", 0..2));
    assert_eq!((n.nets[1].name, n.nets[1].pins.clone()), ("bus[3]", 2..3));
    assert_eq!(n.pins(), 3);
    assert_eq!(
        n.access_of(0),
        [AccessPoint {
            x: 0,
            y: 0,
            layer: 0
        }]
    );
    // A location is (layer, x, y).
    assert_eq!(
        n.access_of(1),
        [
            AccessPoint {
                x: 2,
                y: 1,
                layer: 0
            },
            AccessPoint {
                x: 2,
                y: 1,
                layer: 1
            }
        ]
    );
    assert_eq!(
        n.access_of(2),
        [AccessPoint {
            x: 1,
            y: 0,
            layer: 1
        }]
    );
}

#[test]
fn a_file_without_nets_has_no_pins() {
    let (n, _) = read_nets("\n", "n", 2, 3, 2).unwrap();
    assert_eq!((n.nets.len(), n.pins(), n.access.len()), (0, 0, 0));
}

#[test]
fn net_lines_of_another_form_are_errors() {
    assert_eq!(
        net_err("(\n"),
        one(&IGR0301, "expected a net name, found `(`")
    );
    assert_eq!(
        net_err("a\n[(0, 0, 0)]\n)\n"),
        one(
            &IGR0301,
            "expected `(` after the net name `a`, found `[(0, 0, 0)]`"
        )
    );
    for pin in [
        "[]",
        "[(0, 0)]",
        "[(0, 0, 0, 0)]",
        "[(0, 0, 0) (0, 1, 0)]",
        "[(0, 0, 0),]",
        "(0, 0, 0)",
        "[(0, 0, -1)]",
    ] {
        assert_eq!(
            net_err(&format!("a\n(\n{pin}\n)\n")),
            one(
                &IGR0301,
                &format!("expected `[(layer, x, y), ...]` or `)`, found `{pin}`")
            ),
            "{pin}"
        );
    }
    assert_eq!(
        net_err("a\n(\n[(0, 0, 0)]\n"),
        one(&IGR0301, "the file ends inside the net `a`")
    );
}

#[test]
fn an_access_point_outside_the_grid_is_an_error() {
    for (point, shown) in [
        ("(2, 0, 0)", "layer 2, x 0, y 0"),
        ("(0, 3, 0)", "layer 0, x 3, y 0"),
        ("(0, 0, 2)", "layer 0, x 0, y 2"),
        ("(0, 70000, 0)", "layer 0, x 70000, y 0"),
    ] {
        assert_eq!(
            net_err(&format!("a\n(\n[(1, 2, 1), {point}]\n)\n")),
            one(
                &IGR0302,
                &format!("the access point ({shown}) of net `a` is outside the grid or its layers")
            )
        );
    }
}

#[test]
fn a_net_name_used_twice_is_an_error() {
    assert_eq!(
        net_err("a\n(\n[(0, 0, 0)]\n)\na\n(\n)\n"),
        one(&IGR0303, "the net `a` appears twice")
    );
}

#[test]
fn the_solution_of_the_paper_is_read() {
    let (nets, notes) = read_route(ROUTE, "r").unwrap();
    assert_eq!(notes.len(), 0);
    assert_eq!(nets.len(), 1);
    assert_eq!(nets[0].name, "Net0");
    assert_eq!(nets[0].segments.len(), 7);
    assert_eq!(
        nets[0].segments[3],
        Segment {
            from: (0, 2, 2),
            to: (3, 2, 2)
        }
    );
    assert_eq!(
        nets[0].segments[6],
        Segment {
            from: (3, 3, 0),
            to: (3, 3, 1)
        }
    );
}

#[test]
fn a_solution_written_is_read_back() {
    let (nets, _) = read_route(ROUTE, "r").unwrap();
    let empty = RouteNet {
        name: "bus[3]",
        segments: Vec::new(),
    };
    let all = [nets[0].clone(), empty];
    let mut out = Vec::new();
    write_route(&mut out, &all).unwrap();
    let text = String::from_utf8(out).unwrap();
    assert_eq!(text, format!("{ROUTE}bus[3]\n(\n)\n"));
    assert_eq!(read_route(&text, "r").unwrap().0, all);
    assert_eq!(WRITTEN.len(), 4);
}

#[test]
fn solution_lines_of_another_form_are_errors() {
    assert_eq!(
        route_err(")\n"),
        one(&IGR0401, "expected a net name, found `)`")
    );
    assert_eq!(
        route_err("a\n0 0 0 0 0 1\n)\n"),
        one(
            &IGR0401,
            "expected `(` after the net name `a`, found `0 0 0 0 0 1`"
        )
    );
    assert_eq!(
        route_err("a\n(\n0 0 0 0 1\n)\n"),
        one(
            &IGR0401,
            "expected `x y layer x y layer` or `)`, found `0 0 0 0 1`"
        )
    );
    assert_eq!(
        route_err("a\n(\n0 0 0 0 0 1\n"),
        one(&IGR0401, "the file ends inside the solution of net `a`")
    );
}

#[test]
fn a_segment_that_is_not_an_ordered_line_is_refused_by_reader_and_writer() {
    for bad in ["0 0 1 2 3 1", "0 0 1 0 0 1", "0 0 1 1 0 2", "4 0 1 2 0 1"] {
        assert_eq!(
            route_err(&format!("a\n(\n{bad}\n)\n")),
            one(
                &IGR0402,
                &format!("`{bad}` is not a straight line from its lower to its higher end")
            )
        );
    }
    let reversed = RouteNet {
        name: "a",
        segments: vec![Segment {
            from: (4, 0, 1),
            to: (2, 0, 1),
        }],
    };
    let e = write_route(&mut Vec::new(), [&reversed]).unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::InvalidInput);
    assert!(e.to_string().starts_with("IGR0402: a segment of net `a`"));
}
