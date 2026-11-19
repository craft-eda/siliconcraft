#![allow(clippy::unwrap_used, reason = "test code")]

use super::{
    IGR0001, IGR0002, IGR0003, IGR0004, IGR0005, IGR0006, IGR0101, IGR0102, IGR0103, IGR0104, Pin,
    RouteNet, Segment, WRITTEN, read, read_route, write,
};

/// The sample input of the contest page (`eval2008.zip`, file `3d.txt`).
const SAMPLE: &str = "grid 3 3 2\nvertical capacity 0 1\nhorizontal capacity 1 0\n\
minimum width 1 1\nminimum spacing 0 0\nvia spacing 0 0\n0 0 10 10\nnum net 1\n\
A 0 2 1\n 5  5 1\n25  5 1\n4\n1 0 1   2 0 1   0\n1 1 1   2 1 1   0\n0 0 2   0 1 2   0\n\
1 1 2   1 2 2   0\n";

fn codes(text: &str) -> Vec<(String, String)> {
    read(text, "p")
        .unwrap_err()
        .into_iter()
        .map(|d| (d.code().as_str().to_owned(), d.message))
        .collect()
}

fn one(code: &sc_api::diag::Code, msg: &str) -> Vec<(String, String)> {
    vec![(code.as_str().to_owned(), msg.to_owned())]
}

#[test]
fn the_contest_sample_is_read() {
    let (p, notes) = read(SAMPLE, "p").unwrap();
    assert_eq!(notes.len(), 0);
    assert_eq!((p.tiles_x, p.tiles_y, p.layers()), (3, 3, 2));
    assert_eq!(p.vertical_capacity, [0, 1]);
    assert_eq!(p.horizontal_capacity, [1, 0]);
    assert_eq!(p.tile, (10, 10));
    assert_eq!(p.nets.len(), 1);
    assert_eq!(p.nets[0].name, "A");
    assert_eq!(p.nets[0].minimum_width, 1);
    assert_eq!(
        p.pins_of(0),
        [
            Pin {
                x: 5,
                y: 5,
                layer: 1
            },
            Pin {
                x: 25,
                y: 5,
                layer: 1
            }
        ]
    );
    assert_eq!(p.adjustments.len(), 4);
    assert_eq!(p.adjustments[2].from, (0, 0, 2));
    assert_eq!(p.adjustments[2].to, (0, 1, 2));
    assert_eq!(p.tile_of(25, 5), (2, 0));
    assert_eq!(p.centre(1, 0), (15, 5));
}

#[test]
fn the_origin_and_the_tile_may_be_on_two_lines() {
    let text = SAMPLE.replace("0 0 10 10\n", "0 0\n10 10\n");
    assert_eq!(read(&text, "p").unwrap().0.tile, (10, 10));
}

#[test]
fn a_file_without_the_adjustment_count_has_a_note() {
    let text = SAMPLE.split("4\n1 0 1").next().unwrap();
    let (p, notes) = read(text, "p").unwrap();
    assert_eq!(p.adjustments.len(), 0);
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].code(), IGR0005);
}

#[test]
fn crafted_problems_are_rejected() {
    assert_eq!(
        codes(&SAMPLE.replace("grid 3 3 2", "grid 3 3")),
        one(&IGR0001, "expected `grid x y layers`, found `grid 3 3`")
    );
    assert_eq!(
        codes(&SAMPLE.replace("grid 3 3 2", "grid 0 3 2")),
        one(
            &IGR0002,
            "the grid 0 x 3 is not between 1 and 65535 tiles per axis"
        )
    );
    assert_eq!(
        codes(&SAMPLE.replace("capacity 0 1", "capacity 0 1 2")),
        one(&IGR0002, "`vertical capacity` has 3 values for 2 layers")
    );
    assert_eq!(
        codes(&SAMPLE.replace("0 0 10 10", "0 0 0 10")),
        one(&IGR0002, "a tile has no width or height")
    );
    assert_eq!(
        codes(&SAMPLE.replace("25  5 1", "25  5 3")),
        one(&IGR0002, "pin layer 3 is not between 1 and 2")
    );
    assert_eq!(
        codes(&SAMPLE.replace("25  5 1", "30  5 1")),
        one(
            &IGR0002,
            "the pin (30, 5) of net `A` is outside the routing region"
        )
    );
    assert_eq!(
        codes(&SAMPLE.replace("A 0 2 1", "A 0 3 1")),
        one(&IGR0001, "expected `x y layer`, found `4`")
    );
}

#[test]
fn crafted_adjustments_and_nets_are_rejected() {
    assert_eq!(
        codes(&SAMPLE.replace("1 1 2   1 2 2   0", "1 1 2   1 3 2   0")),
        one(
            &IGR0003,
            "`1 1 2   1 3 2   0` does not join two adjacent tiles of one layer inside the grid"
        )
    );
    assert_eq!(
        codes(&SAMPLE.replace("1 1 2   1 2 2   0", "1 1 1   1 2 2   0")),
        one(
            &IGR0003,
            "`1 1 1   1 2 2   0` does not join two adjacent tiles of one layer inside the grid"
        )
    );
    assert_eq!(
        codes(&SAMPLE.replace("num net 1\nA 0 2 1", "num net 2\nA 0 2 1")),
        one(&IGR0001, "expected `name id pins minimum_width`, found `4`")
    );
    let dup = SAMPLE.replace(
        "num net 1\nA 0 2 1\n 5  5 1\n25  5 1\n",
        "num net 2\nA 0 1 1\n5 5 1\nA 1 1 1\n5 5 1\n",
    );
    assert_eq!(codes(&dup), one(&IGR0004, "the net `A` appears twice"));
    assert_eq!(
        codes(&SAMPLE.replace("4\n1 0 1", "9\n1 0 1")),
        one(
            &IGR0001,
            "the file ends before the capacity adjustments that the count announces"
        )
    );
    assert_eq!(
        codes(&format!("{SAMPLE}x\n")),
        one(
            &IGR0001,
            "expected the number of capacity adjustments, found `x`"
        )
    );
    assert_eq!(
        codes("grid 1 1 1\n"),
        one(&IGR0001, "the file ends before `vertical capacity`")
    );
}

#[test]
fn a_huge_count_allocates_nothing() {
    let text = SAMPLE.replace("num net 1\n", "num net 4000000000\n");
    let e = codes(&text);
    assert_eq!(e.len(), 1);
    assert_eq!(e[0].0, IGR0001.as_str());
}

fn route(p: &super::Problem<'_>) -> Vec<RouteNet<'static>> {
    let _ = p;
    vec![
        RouteNet {
            name: "A",
            id: 0,
            segments: vec![
                Segment {
                    from: (5, 5, 1),
                    to: (15, 5, 1),
                },
                Segment {
                    from: (15, 5, 1),
                    to: (15, 5, 2),
                },
            ],
        },
        RouteNet {
            name: "B",
            id: 7,
            segments: Vec::new(),
        },
    ]
}

#[test]
fn a_written_route_reads_back_equal() {
    let (p, _) = read(SAMPLE, "p").unwrap();
    let nets = route(&p);
    let mut buf = Vec::new();
    write(&mut buf, &nets).unwrap();
    let text = String::from_utf8(buf).unwrap();
    assert_eq!(
        text,
        "A 0 2\n(5,5,1)-(15,5,1)\n(15,5,1)-(15,5,2)\n!\nB 7 0\n!\n"
    );
    let (back, _) = read_route(&text, "r").unwrap();
    assert_eq!(back, nets);
}

#[test]
fn the_contest_sample_output_is_read() {
    let text = "A 0 2\n(5,5,1)-(15,5,1)\n(15,5,1)-(25,5,1)\n!\n";
    let (r, _) = read_route(text, "r").unwrap();
    assert_eq!(r[0].segments.len(), 2);
    // the count is optional
    let (r, _) = read_route("A 0\n(5,5,1)-(15,5,1)\n!\n", "r").unwrap();
    assert_eq!(r[0].segments.len(), 1);
}

#[test]
fn crafted_routes_are_rejected() {
    let err = |t: &str| -> (String, String) {
        let d = read_route(t, "r").unwrap_err().remove(0);
        (d.code().as_str().to_owned(), d.message)
    };
    assert_eq!(
        err("A 0 1\n(5,5,1)-(15,15,1)\n!\n"),
        (
            IGR0102.as_str().to_owned(),
            "`(5,5,1)-(15,15,1)` is not a straight line".into()
        )
    );
    assert_eq!(err("A 0 1\n(5,5,1)-(5,5,1)\n!\n").0, IGR0102.as_str());
    assert_eq!(
        err("A 0 1\n(5,5,0)-(5,5,2)\n!\n"),
        (
            IGR0104.as_str().to_owned(),
            "`(5,5,0)-(5,5,2)` is on layer 0; layers count from 1".into()
        )
    );
    assert_eq!(
        err("A 0 1\n(5,5,1)-(15,5\n!\n"),
        (
            IGR0101.as_str().to_owned(),
            "expected `(x,y,layer)-(x,y,layer)` or `!`, found `(5,5,1)-(15,5`".into()
        )
    );
    assert_eq!(
        err("A 0 1\n(5,5,1)-(15,5,1)\n"),
        (
            IGR0101.as_str().to_owned(),
            "the file ends inside the route of net `A`".into()
        )
    );
    assert_eq!(err("A\n").0, IGR0101.as_str());
}

#[test]
fn the_writer_refuses_a_diagonal() {
    let bad = [RouteNet {
        name: "A",
        id: 0,
        segments: vec![Segment {
            from: (0, 0, 1),
            to: (5, 5, 1),
        }],
    }];
    let e = write(&mut Vec::new(), &bad).unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::InvalidInput);
    assert!(e.to_string().starts_with("IGR0102"));
}

#[test]
fn the_written_list_names_what_the_writer_emits() {
    assert_eq!(
        WRITTEN,
        [
            ("route", "net_header"),
            ("route", "segment"),
            ("route", "net_end")
        ]
    );
    for (ctx, name) in WRITTEN {
        assert!(
            super::CONSTRUCTS
                .iter()
                .any(|c| c.context == *ctx && c.name == *name)
        );
    }
}

#[test]
fn an_adjustment_with_huge_differences_does_not_overflow() {
    // The differences sum to 1 modulo 2^32 on each axis alone: 4294967295 + 2.
    for line in [
        "0 0 1   4294967295 2 1   0",
        "0 0 1   2 4294967295 1   0",
        "4294967295 0 1   0 2 1   0",
        "0 4294967295 1   2 0 1   0",
    ] {
        let text = SAMPLE.replace("1 1 2   1 2 2   0", line);
        assert_eq!(
            codes(&text),
            one(
                &IGR0003,
                &format!("`{line}` does not join two adjacent tiles of one layer inside the grid")
            ),
            "{line}"
        );
    }
}

#[test]
fn adjustment_groups_repeat_and_a_later_line_sets_the_edge_again() {
    let text = format!("{SAMPLE}\n2\n0 0 1 1 0 1 5\n1 0 1 2 0 1 6\n1\n0 0 1 1 0 1 7\n");
    let (p, notes) = read(&text, "p").unwrap();
    assert_eq!(notes.len(), 0);
    assert_eq!(p.adjustments.len(), 7);
    assert_eq!(p.adjustments[6].capacity, 7);
    // a group that is cut short
    assert_eq!(
        codes(&format!("{SAMPLE}2\n0 0 1 1 0 1 5\n")),
        one(
            &IGR0001,
            "the file ends before the capacity adjustments that the count announces"
        )
    );
}

#[test]
fn end_of_file_diagnostics_point_at_the_end() {
    let end = |text: &str| -> (u32, u32) {
        let d = read(text, "p").unwrap_err().remove(0);
        match &d.locations[0] {
            sc_api::diag::Location::Span { start, end, .. } => (*start, *end),
            l @ sc_api::diag::Location::Object { .. } => panic!("{l:?}"),
        }
    };
    let cut = SAMPLE.replace("4\n1 0 1", "9\n1 0 1");
    let n = u32::try_from(cut.len()).unwrap();
    assert_eq!(end(&cut), (n, n));
    let (_, notes) = read(SAMPLE.split("4\n1 0 1").next().unwrap(), "p").unwrap();
    let cut = SAMPLE.split("4\n1 0 1").next().unwrap();
    let n = u32::try_from(cut.len()).unwrap();
    assert!(matches!(
        &notes[0].locations[0],
        sc_api::diag::Location::Span { start, end, .. } if (*start, *end) == (n, n)
    ));
    let d = read_route("A 0 1\n(5,5,1)-(15,5,1)\n", "r")
        .unwrap_err()
        .remove(0);
    let n = u32::try_from("A 0 1\n(5,5,1)-(15,5,1)\n".len()).unwrap();
    assert!(matches!(
        &d.locations[0],
        sc_api::diag::Location::Span { start, end, .. } if (*start, *end) == (n, n)
    ));
}

#[test]
fn nets_wider_than_a_layer_have_a_note() {
    let text = SAMPLE.replace("A 0 2 1", "A 0 2 3");
    let (p, notes) = read(&text, "p").unwrap();
    assert!(p.is_wide(0));
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].code(), IGR0006);
    assert_eq!(
        notes[0].message,
        "1 nets are wider than the minimum width of a layer; the first is `A` with width 3"
    );
    assert!(!read(SAMPLE, "p").unwrap().0.is_wide(0));
}

#[test]
fn a_segment_count_that_differs_has_a_note() {
    let (r, notes) = read_route(
        "A 0 3\n(5,5,1)-(15,5,1)\n!\nB 1\n(5,5,1)-(15,5,1)\n!\n",
        "r",
    )
    .unwrap();
    assert_eq!(r.len(), 2);
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].code(), IGR0103);
    assert_eq!(notes[0].message, "net `A` announces 3 segments and has 1");
    assert_eq!(
        read_route("A 0 1\n(5,5,1)-(15,5,1)\n!\n", "r")
            .unwrap()
            .1
            .len(),
        0
    );
}

#[test]
fn the_writer_refuses_layer_zero() {
    let bad = [RouteNet {
        name: "A",
        id: 0,
        segments: vec![Segment {
            from: (5, 5, 0),
            to: (5, 5, 2),
        }],
    }];
    let e = write(&mut Vec::new(), &bad).unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::InvalidInput);
    assert_eq!(
        e.to_string(),
        "IGR0104: a segment of net `A` is on layer 0, layers count from 1: Segment { from: (5, 5, 0), to: (5, 5, 2) }"
    );
}
