#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::cast_precision_loss,
    reason = "test code"
)]

use serde_json::json;

use super::wire::{Check, ColourRow, ColourWire, Node, Slack, Sort};
use super::{Answer, Ask, Hier, Legend, Reply, TreeRow, Uncoloured, Why};

const CID: &str = "c1";

fn node(id: u32, name: &str, parent: Option<u32>, depth: u32, children: u32, cells: u64) -> Node {
    Node {
        id,
        name: name.to_owned(),
        module: format!("m_{name}"),
        path: String::new(),
        depth,
        parent,
        children,
        cells,
        macros: 0,
        area: cells as f64 * 2.0,
        share: cells as f64 / 10.0,
        by_function: [0.0; 3],
        bbox: Some([0, 0, 100, 100]),
        utilisation: None,
        levels: 4,
        centre: None,
        more: None,
        hits: [Vec::new(), Vec::new()],
    }
}

/// top (1) with children a (2, has 2 children), b (3), c (4); a has a1 (5) and a2 (6).
fn model() -> Hier {
    let mut h = Hier::new(CID);
    let asks = h.tick(0.0);
    assert_eq!(asks, [Ask::Top { cid: CID.into() }]);
    h.apply(
        0.1,
        CID,
        Answer {
            ask: asks[0].clone(),
            reply: Reply::Top(Box::new(node(0, "top", None, 0, 3, 1000))),
        },
    );
    h
}

fn children(h: &mut Hier, parent: u32, items: Vec<Node>, next: Option<u64>) {
    h.apply(
        0.2,
        CID,
        Answer {
            ask: Ask::Children {
                cid: CID.into(),
                node: parent,
                sort: h.sort,
                after: 0,
            },
            reply: Reply::Children(items, next),
        },
    );
}

fn state(version: u64, colours: &[(u32, u8, bool)], selection: &[u32]) -> ColourWire {
    ColourWire {
        version,
        digest: format!("d{version}"),
        colours: colours
            .iter()
            .map(|(n, slot, hidden)| ColourRow {
                node: *n,
                name: format!("n{n}"),
                path: format!("p{n}"),
                slot: *slot,
                hidden: *hidden,
                cells: 10,
                share: 12.0,
                bbox: None,
                centre: None,
            })
            .collect(),
        selection: selection.to_vec(),
        colours_total: u32::try_from(colours.len()).unwrap(),
        visible_total: u32::try_from(colours.iter().filter(|c| !c.2).count()).unwrap(),
        used: colours
            .iter()
            .map(|c| c.1)
            .collect::<std::collections::BTreeSet<u8>>()
            .into_iter()
            .collect(),
        own_share: 10.0,
        ..ColourWire::default()
    }
}

/// The server's answer to the colours of `nodes` (`node`, and the hue with the node it is set on)
/// for the version the model has.
fn shown(h: &mut Hier, nodes: &[(u32, Option<(u8, u32)>)]) {
    let version = h.colours.version;
    h.apply(
        0.4,
        CID,
        Answer {
            ask: Ask::Shown {
                cid: CID.into(),
                from: super::wire::block_of(nodes[0].0),
                version,
            },
            reply: Reply::Colour(ColourWire {
                version,
                shown: nodes
                    .iter()
                    .map(|(node, c)| super::wire::ShownWire {
                        node: *node,
                        slot: c.map(|c| c.0),
                        from: c.map(|c| c.1),
                    })
                    .collect(),
                ..ColourWire::default()
            }),
        },
    );
}

/// The asks of `asks` besides those of the shown colours.
fn not_shown(asks: Vec<Ask>) -> Vec<Ask> {
    asks.into_iter()
        .filter(|a| !matches!(a, Ask::Shown { .. }))
        .collect()
}

fn set_state(h: &mut Hier, s: ColourWire) {
    h.apply(
        0.3,
        CID,
        Answer {
            ask: Ask::Colour {
                cid: CID.into(),
                params: json!({}),
            },
            reply: Reply::Colour(s),
        },
    );
}

/// The answer of a `view.select` command of this window.
fn set_selection(h: &mut Hier, s: ColourWire) {
    h.apply(
        0.3,
        CID,
        Answer {
            ask: Ask::Select {
                cid: CID.into(),
                params: json!({"op": "set", "nodes": []}),
            },
            reply: Reply::Colour(s),
        },
    );
}

fn tree3(h: &mut Hier) {
    // The top is open and its first page is asked on the next tick.
    let asks = h.tick(1.0);
    assert!(
        asks.iter().any(|a| matches!(
            a,
            Ask::Children {
                node: 0,
                after: 0,
                ..
            }
        )),
        "{asks:?}"
    );
    children(
        h,
        0,
        vec![
            node(1, "a", Some(0), 1, 2, 600),
            node(2, "b", Some(0), 1, 0, 300),
            node(3, "c", Some(0), 1, 0, 100),
        ],
        None,
    );
}

fn ids(rows: &[TreeRow]) -> Vec<u32> {
    rows.iter()
        .filter_map(|r| match r {
            TreeRow::Node { id, .. } => Some(*id),
            _ => None,
        })
        .collect()
}

#[test]
fn the_top_is_asked_first_and_then_its_children_a_page_at_a_time() {
    let mut h = model();
    assert_eq!(h.levels(), Some(4));
    let asks = h.tick(1.0);
    assert!(
        matches!(
            asks.last(),
            Some(Ask::Children {
                node: 0,
                sort: Sort::Area,
                after: 0,
                ..
            })
        ),
        "{asks:?}"
    );
    // While the page is on its way the row says so, and nothing is asked twice.
    assert_eq!(
        *h.rows(),
        [
            TreeRow::Node {
                id: 0,
                depth: 0,
                open: true,
                matched: true
            },
            TreeRow::Loading {
                parent: 0,
                depth: 1
            }
        ][..1]
            .iter()
            .cloned()
            .chain([TreeRow::Loading {
                parent: 0,
                depth: 1
            }])
            .collect::<Vec<_>>()
    );
    assert!(
        h.tick(1.1)
            .iter()
            .all(|a| !matches!(a, Ask::Children { .. }))
    );
    // A page with more to come shows the row `50 of 96 loaded`.
    children(
        &mut h,
        0,
        vec![
            node(1, "a", Some(0), 1, 0, 6),
            node(2, "b", Some(0), 1, 0, 3),
        ],
        Some(2),
    );
    let rows = h.rows();
    assert_eq!(ids(&rows), [0, 1, 2]);
    assert_eq!(
        rows.last(),
        Some(&TreeRow::More {
            parent: 0,
            depth: 1,
            loaded: 2,
            total: 3
        })
    );
    // Show next asks the page after the cursor and only then.
    assert!(
        h.tick(2.0)
            .iter()
            .all(|a| !matches!(a, Ask::Children { .. }))
    );
    h.show_more(Some(0));
    let asks = h.tick(2.1);
    assert!(
        matches!(
            asks.as_slice(),
            [Ask::Children {
                node: 0,
                after: 2,
                ..
            }]
        ),
        "{asks:?}"
    );
    children(&mut h, 0, vec![node(3, "c", Some(0), 1, 0, 1)], None);
    assert_eq!(ids(&h.rows()), [0, 1, 2, 3]);
    assert!(!h.rows().iter().any(|r| matches!(r, TreeRow::More { .. })));
}

#[test]
fn opening_a_node_loads_its_children_and_closing_hides_them() {
    let mut h = model();
    tree3(&mut h);
    assert_eq!(ids(&h.rows()), [0, 1, 2, 3]);
    // A leaf has no twist.
    h.toggle(2);
    assert!(!h.open.contains(&2));
    h.toggle(1);
    let asks = not_shown(h.tick(3.0));
    assert!(
        matches!(
            asks.as_slice(),
            [Ask::Children {
                node: 1,
                after: 0,
                ..
            }]
        ),
        "{asks:?}"
    );
    assert!(h.rows().contains(&TreeRow::Loading {
        parent: 1,
        depth: 2
    }));
    children(
        &mut h,
        1,
        vec![
            node(4, "a1", Some(1), 2, 0, 400),
            node(5, "a2", Some(1), 2, 0, 200),
        ],
        None,
    );
    assert_eq!(ids(&h.rows()), [0, 1, 4, 5, 2, 3]);
    h.toggle(1);
    assert_eq!(ids(&h.rows()), [0, 1, 2, 3]);
    // Open again: the pages are kept, nothing is asked.
    h.toggle(1);
    assert!(
        h.tick(4.0)
            .iter()
            .all(|a| !matches!(a, Ask::Children { .. }))
    );
    assert_eq!(ids(&h.rows()), [0, 1, 4, 5, 2, 3]);
}

#[test]
fn a_new_order_loads_the_pages_again() {
    let mut h = model();
    tree3(&mut h);
    h.set_sort(Sort::Name);
    let asks = h.tick(5.0);
    assert!(
        matches!(
            asks.as_slice(),
            [Ask::Children {
                node: 0,
                sort: Sort::Name,
                after: 0,
                ..
            }]
        ),
        "{asks:?}"
    );
    assert_eq!(
        ids(&h.rows()),
        [0],
        "the pages of the other order are not shown"
    );
    // An answer of the order before is not taken.
    h.apply(
        5.1,
        CID,
        Answer {
            ask: Ask::Children {
                cid: CID.into(),
                node: 0,
                sort: Sort::Area,
                after: 0,
            },
            reply: Reply::Children(vec![node(9, "x", Some(0), 1, 0, 1)], None),
        },
    );
    assert_eq!(ids(&h.rows()), [0]);
}

/// N4: the colour of a row is the server's: the rows on screen are asked (`view.colour` with
/// `nodes`) once per version of the state, an answer is kept until the next one comes, and the
/// hues in use are the state's, whatever rows the answer carries.
#[test]
fn the_colours_of_the_rows_on_screen_are_asked_of_the_server_once_per_version() {
    let mut h = model();
    tree3(&mut h);
    let shown_asks = |asks: &[Ask]| -> Vec<(u32, u64)> {
        asks.iter()
            .filter_map(|a| match a {
                Ask::Shown { from, version, .. } => Some((*from, *version)),
                _ => None,
            })
            .collect()
    };
    let _ = h.rows();
    assert_eq!(
        shown_asks(&h.tick(2.0)),
        [(0, 0)],
        "the block of the rows on screen, for the version"
    );
    assert!(h.colour_of(1).is_none(), "nothing known yet");
    shown(&mut h, &[(0, None), (1, None), (2, None), (3, None)]);
    assert!(
        shown_asks(&h.tick(2.1)).is_empty(),
        "asked once for the version"
    );
    // A new state: one row of 600 coloured nodes; the rows are asked again, and what was known
    // stays until the answer comes.
    let mut s = state(1, &[(1, 3, false)], &[]);
    s.colours_total = 600;
    s.used = (0..12).collect();
    set_state(&mut h, s);
    assert_eq!(shown_asks(&h.tick(3.0)), [(0, 1)]);
    assert!(h.colour_of(1).is_none());
    shown(
        &mut h,
        &[(0, None), (1, Some((3, 1))), (2, Some((5, 2))), (3, None)],
    );
    let own = h.colour_of(1).unwrap();
    assert!(own.own(1) && own.slot == 3);
    assert_eq!(
        h.colour_of(2).map(|c| c.slot),
        Some(5),
        "a row past the rows of the state"
    );
    assert_eq!(h.own_slot(2), Some(5));
    assert!(h.colour_of(3).is_none());
    assert_eq!(h.used_slots().len(), 12, "the hues in use are the state's");
    // Opened children are asked; an inherited colour names its source.
    h.toggle(1);
    h.tick(3.5);
    children(
        &mut h,
        1,
        vec![
            node(4, "a1", Some(1), 2, 0, 400),
            node(5, "a2", Some(1), 2, 0, 200),
        ],
        None,
    );
    let _ = h.rows();
    assert_eq!(shown_asks(&h.tick(4.0)), [(0, 1)]);
    shown(&mut h, &[(4, Some((3, 1))), (5, Some((3, 1)))]);
    let inh = h.colour_of(4).unwrap();
    assert!(!inh.own(4) && inh.from == 1 && inh.slot == 3);
    assert_eq!(h.own_slot(4), None);
}

#[test]
fn the_filter_is_sent_when_the_text_has_been_still_and_keeps_the_ancestors() {
    let mut h = model();
    tree3(&mut h);
    h.filter = "A".to_owned();
    h.filter_changed(10.0);
    assert!(
        h.tick(10.1).iter().all(|a| !matches!(a, Ask::Find { .. })),
        "the text has not been still"
    );
    let asks = h.tick(10.3);
    let find = asks
        .iter()
        .find(|a| matches!(a, Ask::Find { .. }))
        .cloned()
        .unwrap();
    assert_eq!(
        find,
        Ask::Find {
            cid: CID.into(),
            pat: "A".into(),
            after: None
        }
    );
    assert!(asks.contains(&Ask::Count {
        cid: CID.into(),
        pat: "A".into()
    }));
    assert!(h.filtering());
    h.apply(
        10.4,
        CID,
        Answer {
            ask: Ask::Count {
                cid: CID.into(),
                pat: "A".into(),
            },
            reply: Reply::Count(3),
        },
    );
    assert_eq!(h.count_text(), "3 matches");
    let item =
        |id, parent, depth, matched| (node(id, &format!("n{id}"), parent, depth, 0, 1), matched);
    h.apply(
        10.5,
        CID,
        Answer {
            ask: find,
            reply: Reply::Found(
                vec![
                    item(0, None, 0, false),
                    item(1, Some(0), 1, false),
                    item(4, Some(1), 2, true),
                    item(5, Some(1), 2, true),
                ],
                Some("hier:5".into()),
            ),
        },
    );
    let rows = h.rows();
    assert_eq!(
        rows.iter()
            .map(|r| match r {
                TreeRow::Node { id, matched, .. } => (*id, *matched, false),
                TreeRow::MoreMatches { .. } => (99, true, true),
                _ => (98, false, false),
            })
            .collect::<Vec<_>>(),
        [
            (0, false, false),
            (1, false, false),
            (4, true, false),
            (5, true, false),
            (99, true, true)
        ],
        "ancestors stay, flagged, and a page of matches ends with the row for the rest"
    );
    assert_eq!(
        rows.last(),
        Some(&TreeRow::MoreMatches {
            parent: None,
            depth: 0,
            remaining: None
        })
    );
    // Show next asks the page after the last match.
    h.show_more_matches(None);
    let asks = h.tick(11.0);
    assert!(
        asks.contains(&Ask::Find {
            cid: CID.into(),
            pat: "A".into(),
            after: Some("hier:5".into())
        }),
        "{asks:?}"
    );
    h.apply(
        11.1,
        CID,
        Answer {
            ask: Ask::Find {
                cid: CID.into(),
                pat: "A".into(),
                after: Some("hier:5".into()),
            },
            reply: Reply::Found(vec![], None),
        },
    );
    // A text that is cleared drops the filter.
    h.filter.clear();
    h.filter_changed(12.0);
    h.tick(12.5);
    assert!(!h.filtering());
    assert_eq!(
        h.count_text(),
        "3 at depth 1",
        "nothing coloured: the count of the level shown"
    );
}

#[test]
fn enter_selects_every_match_reading_the_pages_to_the_end() {
    let mut h = model();
    tree3(&mut h);
    h.filter = "x".to_owned();
    h.filter_changed(0.0);
    let asks = h.tick(1.0);
    let find = asks
        .iter()
        .find(|a| matches!(a, Ask::Find { .. }))
        .cloned()
        .unwrap();
    let m = |id| (node(id, &format!("n{id}"), Some(0), 1, 0, 1), true);
    h.apply(
        1.1,
        CID,
        Answer {
            ask: find,
            reply: Reply::Found(vec![m(1), m(2)], Some("hier:2".into())),
        },
    );
    // One command names the pattern: the server reads every page, the window sends no series.
    h.select_matches();
    let asks = h.tick(2.0);
    assert_eq!(
        asks,
        [Ask::Select {
            cid: CID.into(),
            params: json!({"op": "set", "pattern": "x", "match": "fuzzy"})
        }],
        "one request, no node list"
    );
}

#[test]
fn a_parent_with_more_matches_gets_its_row_with_the_number_and_asks_its_own_page() {
    let mut h = model();
    tree3(&mut h);
    h.filter = "x".to_owned();
    h.filter_changed(0.0);
    let find = h
        .tick(1.0)
        .into_iter()
        .find(|a| matches!(a, Ask::Find { .. }))
        .unwrap();
    let mut last = node(2, "n2", Some(1), 2, 0, 1);
    last.more = Some(87);
    h.apply(
        1.1,
        CID,
        Answer {
            ask: find,
            reply: Reply::Found(
                vec![
                    (node(0, "top", None, 0, 3, 1000), false),
                    (node(1, "a", Some(0), 1, 2, 600), false),
                    (node(5, "n5", Some(1), 2, 0, 1), true),
                    (last, true),
                ],
                None,
            ),
        },
    );
    assert_eq!(
        h.rows().last(),
        Some(&TreeRow::MoreMatches {
            parent: Some(1),
            depth: 2,
            remaining: Some(87)
        }),
        "the row sits at the depth of the matches with the real number"
    );
    h.show_more_matches(Some(1));
    let asks = h.tick(2.0);
    assert!(
        asks.iter().any(|a| matches!(
            a,
            Ask::FindUnder { parent: 1, pat, .. } if pat == "x"
        )),
        "{asks:?}"
    );
}

#[test]
fn a_click_selects_a_cmd_click_adds_and_the_pager_texts_follow_the_selection() {
    let mut h = model();
    tree3(&mut h);
    assert_eq!(h.status_text(), None);
    h.click(1, false);
    h.click(2, true);
    let asks = h.tick(2.0);
    assert!(asks.contains(&Ask::Select {
        cid: CID.into(),
        params: json!({"op": "set", "nodes": [1]})
    }));
    assert!(asks.contains(&Ask::Select {
        cid: CID.into(),
        params: json!({"op": "add", "nodes": [2]})
    }));
    let mut one = state(1, &[], &[1]);
    one.selected_cells = 600;
    set_selection(&mut h, one);
    assert_eq!(
        h.status_text().as_deref(),
        Some("Hierarchy · a · 600 cells")
    );
    assert_eq!(h.selected_cells(), 600);
    assert_ne!(h.selected_at, 0);
    let before = h.selected_at;
    let mut two = state(2, &[], &[1, 2]);
    two.selected_cells = 900;
    set_selection(&mut h, two);
    assert_eq!(
        h.status_text().as_deref(),
        Some("2 hierarchies selected · 900 cells")
    );
    assert!(h.selected_at > before);
    set_state(&mut h, state(3, &[(1, 0, false), (2, 1, false)], &[]));
    assert_eq!(h.status_text().as_deref(), Some("2 hierarchies coloured"));
}

#[test]
fn a_double_click_selects_and_zooms_to_the_box_of_the_hierarchy() {
    let mut h = model();
    tree3(&mut h);
    h.double_click(1);
    assert_eq!(h.take_zoom(), Some([0, 0, 100, 100]));
    assert_eq!(h.take_zoom(), None, "once");
    assert!(h.tick(2.0).contains(&Ask::Select {
        cid: CID.into(),
        params: json!({"op": "set", "nodes": [1]})
    }));
    // Several selected hierarchies are zoomed to as one box.
    let mut b = node(2, "b", Some(0), 1, 0, 300);
    b.bbox = Some([50, -20, 300, 80]);
    children(&mut h, 0, vec![node(1, "a", Some(0), 1, 2, 600), b], None);
    set_state(&mut h, state(1, &[], &[1, 2]));
    h.zoom_to_selected();
    assert_eq!(h.take_zoom(), Some([0, -20, 300, 100]));
}

#[test]
fn the_count_and_the_depth_of_the_colours() {
    let mut h = model();
    tree3(&mut h);
    let mut s = state(1, &[(1, 0, false), (2, 1, false), (3, 2, false)], &[]);
    s.depth = Some(1);
    set_state(&mut h, s);
    assert_eq!(h.colour_depth(), Some(1));
    assert_eq!(h.count_text(), "3 at depth 1");
    h.toggle(1);
    h.tick(3.0);
    children(&mut h, 1, vec![node(4, "a1", Some(1), 2, 0, 4)], None);
    // The level is the state's: none when the colours are at several.
    set_state(&mut h, state(2, &[(1, 0, false), (4, 1, false)], &[]));
    assert_eq!(h.colour_depth(), None);
    assert_eq!(
        h.count_text(),
        "",
        "no count of the colours when they are at several levels"
    );
}

#[test]
fn the_depth_field_is_checked_against_the_levels_before_the_command_is_sent() {
    let mut h = model();
    for bad in ["", "0", "x", "4", "-1"] {
        assert!(!h.colour_depth_from(bad), "{bad:?}");
    }
    assert!(
        h.tick(1.0)
            .iter()
            .all(|a| !matches!(a, Ask::Colour { params, .. } if params["op"] == "depth"))
    );
    assert!(h.colour_depth_from(" 2 "));
    assert!(h.tick(1.1).contains(&Ask::Colour {
        cid: CID.into(),
        params: json!({"op": "depth", "depth": 2})
    }));
    assert!(h.colour_depth_below(1, "1"));
    assert!(h.tick(1.2).contains(&Ask::Colour {
        cid: CID.into(),
        params: json!({"op": "depth", "node": 1, "depth": 1})
    }));
}

#[test]
fn every_colour_action_is_a_command_of_the_server() {
    let mut h = model();
    h.set_colour(3, 5);
    h.clear_colour(3);
    h.clear_below(1);
    h.colour_children(1);
    h.clear_all();
    h.set_visible(3, false);
    h.set_visible_all(true);
    let ops: Vec<serde_json::Value> = h
        .tick(1.0)
        .into_iter()
        .filter_map(|a| match a {
            Ask::Colour { params, .. } if params.get("op").is_some() => Some(params),
            _ => None,
        })
        .collect();
    assert_eq!(
        ops,
        [
            json!({"op": "set", "node": 3, "slot": 5}),
            json!({"op": "clear", "node": 3}),
            json!({"op": "clear_below", "node": 1}),
            json!({"op": "children", "node": 1}),
            json!({"op": "clear_all"}),
            json!({"op": "visible", "node": 3, "on": false}),
            json!({"op": "visible", "on": true}),
        ]
    );
    assert!(
        h.open.contains(&1),
        "the children of a node are shown once they are coloured"
    );
}

#[test]
fn the_state_of_the_server_is_polled_and_an_answer_of_another_view_is_dropped() {
    let mut h = model();
    let polls = |h: &mut Hier, t: f64| {
        h.tick(t)
            .iter()
            .filter(|a| matches!(a, Ask::Colour { params, .. } if params.get("since").is_some()))
            .count()
    };
    assert_eq!(polls(&mut h, 1.0), 1);
    assert_eq!(polls(&mut h, 1.2), 0, "one is on its way");
    set_state(&mut h, state(1, &[(0, 0, false)], &[]));
    assert_eq!(polls(&mut h, 1.5), 0, "not before a second");
    assert_eq!(
        polls(&mut h, 2.5),
        0,
        "a dock that is not shown polls every five seconds"
    );
    h.touch(2.6);
    assert_eq!(polls(&mut h, 2.7), 1);
    // The answer of another content id is dropped.
    h.apply(
        3.0,
        "other",
        Answer {
            ask: Ask::Colour {
                cid: "other".into(),
                params: json!({}),
            },
            reply: Reply::Colour(state(9, &[(0, 4, false)], &[0])),
        },
    );
    assert_eq!(h.colours.version, 1);
    // A new content id starts the browser over and keeps the options of the view.
    h.legend_on = false;
    h.opacity = 35;
    h.uncoloured = Uncoloured::Dimmed;
    h.sync_cid("c2");
    assert!(h.top.is_none() && h.colours.colours.is_empty());
    assert!(!h.legend_on && h.opacity == 35 && h.uncoloured == Uncoloured::Dimmed);
    assert_eq!(h.tick(5.0), [Ask::Top { cid: "c2".into() }]);
}

#[test]
fn a_failed_request_waits_before_the_next() {
    let mut h = Hier::new(CID);
    let asks = h.tick(0.0);
    h.apply(
        0.1,
        CID,
        Answer {
            ask: asks[0].clone(),
            reply: Reply::Failed("down".into()),
        },
    );
    assert_eq!(h.error.as_deref(), Some("down"));
    assert!(h.tick(1.0).is_empty(), "the next waits");
    assert_eq!(h.tick(4.0), [Ask::Top { cid: CID.into() }]);
}

#[test]
fn the_node_in_properties_is_asked_for_with_its_timing_once() {
    let mut h = model();
    h.sync_timer(Some(1));
    tree3(&mut h);
    set_state(&mut h, state(1, &[], &[1]));
    let asks = h.tick(2.0);
    assert!(
        asks.contains(&Ask::Object {
            cid: CID.into(),
            node: 1
        }),
        "{asks:?}"
    );
    let n = node(1, "a", Some(0), 1, 2, 600);
    h.apply(
        2.1,
        CID,
        Answer {
            ask: Ask::Object {
                cid: CID.into(),
                node: 1,
            },
            reply: Reply::Object(
                Box::new(n.clone()),
                vec![node(0, "top", None, 0, 3, 1000), n],
            ),
        },
    );
    assert_eq!(h.details.as_ref().unwrap().path.len(), 2);
    let asks = h.tick(2.2);
    assert!(
        asks.contains(&Ask::Slack {
            cid: CID.into(),
            node: 1
        }),
        "{asks:?}"
    );
    let s = Slack {
        node: 1,
        setup: Check {
            timed: 412,
            failing: 3,
            worst: Some(-1284.0),
        },
        hold: Check::default(),
    };
    h.apply(
        2.3,
        CID,
        Answer {
            ask: Ask::Slack {
                cid: CID.into(),
                node: 1,
            },
            reply: Reply::Slack(s),
        },
    );
    assert_eq!(h.slack, Some((1, Some(s))));
    assert!(
        h.tick(2.4)
            .iter()
            .all(|a| !matches!(a, Ask::Slack { .. } | Ask::Object { .. }))
    );
    // A timer that is still being built is asked again a second later, not taken for `not run`.
    h.slack = None;
    h.apply(
        2.35,
        CID,
        Answer {
            ask: Ask::Slack {
                cid: CID.into(),
                node: 1,
            },
            reply: Reply::Pending,
        },
    );
    assert_eq!(h.slack, None);
    assert!(h.tick(2.6).iter().all(|a| !matches!(a, Ask::Slack { .. })));
    assert!(h.tick(3.4).contains(&Ask::Slack {
        cid: CID.into(),
        node: 1
    }));
    h.apply(
        3.45,
        CID,
        Answer {
            ask: Ask::Slack {
                cid: CID.into(),
                node: 1,
            },
            reply: Reply::Slack(s),
        },
    );
    // Timing that has not run is a state of its own.
    set_state(&mut h, state(2, &[], &[2]));
    h.tick(3.0);
    h.apply(
        3.1,
        CID,
        Answer {
            ask: Ask::Object {
                cid: CID.into(),
                node: 2,
            },
            reply: Reply::Object(Box::new(node(2, "b", Some(0), 1, 0, 300)), vec![]),
        },
    );
    h.tick(3.2);
    h.apply(
        3.3,
        CID,
        Answer {
            ask: Ask::Slack {
                cid: CID.into(),
                node: 2,
            },
            reply: Reply::NoTiming,
        },
    );
    assert_eq!(h.slack, Some((2, None)));
    // Nothing selected: the card is gone.
    set_state(&mut h, state(3, &[], &[]));
    h.tick(4.0);
    assert!(h.details.is_none() && h.slack.is_none());
}

/// The shown colours are asked in fixed blocks with the version in the request: the same state
/// gives the same request whatever rows are on screen, another state another one, so a snapshot
/// of files holds one answer for each.
#[test]
fn the_request_for_shown_colours_is_the_same_for_a_state_whatever_rows_are_on_screen() {
    let first = |h: &mut Hier| {
        h.tick(2.0)
            .into_iter()
            .find(|a| matches!(a, Ask::Shown { .. }))
    };
    let mut open = model();
    tree3(&mut open);
    let mut closed = model();
    tree3(&mut closed);
    closed.toggle(0);
    assert_ne!(open.rows().len(), closed.rows().len());
    let (a, b) = (first(&mut open), first(&mut closed));
    assert!(a.is_some());
    assert_eq!(a, b);
    // The request that goes out holds the version, and a name of a file differs with it.
    let name = |version: u64| {
        crate::webfiles::answer_file(
            "POST",
            &format!("/v1/{}/cmd/view.colour", "0".repeat(64)),
            Some(&super::wire::shown_params(0, version)),
        )
    };
    assert_eq!(name(3), name(3));
    assert_ne!(name(3), name(4));
    assert_eq!(super::wire::block_of(199), 0);
    assert_eq!(super::wire::block_of(200), 200);
    assert_eq!(super::wire::block_of(437), 400);
}

/// A snapshot has states, not a history: after a state of a lower version than the one shown, what
/// was known of the higher one is dropped, and an answer of the higher one that was on its way is
/// not taken for the state.
#[test]
fn a_state_of_a_lower_version_drops_what_is_known() {
    let mut h = model();
    tree3(&mut h);
    let _ = h.rows();
    set_state(&mut h, state(5, &[(1, 3, false)], &[]));
    shown(
        &mut h,
        &[(0, None), (1, Some((3, 1))), (2, None), (3, None)],
    );
    assert_eq!(h.colour_of(1).map(|c| c.slot), Some(3));
    assert!(h.shown_known());
    // The window goes back to version 2, where nothing is known yet.
    set_state(&mut h, state(2, &[(2, 7, false)], &[]));
    assert!(
        h.colour_of(1).is_none(),
        "the colours of version 5 are gone"
    );
    assert!(!h.shown_known());
    let asks = h.tick(5.0);
    assert!(
        asks.contains(&Ask::Shown {
            cid: CID.into(),
            from: 0,
            version: 2
        }),
        "{asks:?}"
    );
    // The answer of version 5 that was on its way is dropped; the ask is made again.
    h.apply(
        5.1,
        CID,
        Answer {
            ask: Ask::Shown {
                cid: CID.into(),
                from: 0,
                version: 5,
            },
            reply: Reply::Colour(ColourWire {
                version: 5,
                shown: vec![super::wire::ShownWire {
                    node: 1,
                    slot: Some(3),
                    from: Some(1),
                }],
                ..ColourWire::default()
            }),
        },
    );
    assert!(h.colour_of(1).is_none() && !h.shown_known());
    assert!(
        h.tick(6.5)
            .iter()
            .any(|a| matches!(a, Ask::Shown { version: 2, .. }))
    );
    // The answer of version 2 is taken.
    let mut at2 = h.colours.clone();
    at2.version = 2;
    h.apply(
        6.6,
        CID,
        Answer {
            ask: Ask::Shown {
                cid: CID.into(),
                from: 0,
                version: 2,
            },
            reply: Reply::Colour(ColourWire {
                shown: vec![super::wire::ShownWire {
                    node: 2,
                    slot: Some(7),
                    from: Some(2),
                }],
                ..at2
            }),
        },
    );
    assert_eq!(h.colour_of(2).map(|c| c.slot), Some(7));
}

/// A cell whose chain of nodes spans two blocks waits for both: the answer of the first block
/// does not decide the pick.
#[test]
fn a_pick_waits_until_every_block_of_its_chain_is_known() {
    let mut h = model();
    tree3(&mut h);
    set_state(&mut h, state(1, &[(1, 2, false)], &[]));
    h.pick_cell(9, false);
    let ask = Ask::Owner {
        cid: CID.into(),
        row: 9,
        why: Why::Pick(false),
    };
    assert!(h.tick(2.0).contains(&ask));
    let chain = vec![
        node(0, "top", None, 0, 3, 1000),
        node(1, "a", Some(0), 1, 2, 600),
        node(250, "deep", Some(1), 2, 0, 400),
    ];
    h.apply(
        2.1,
        CID,
        Answer {
            ask,
            reply: Reply::Chain(chain),
        },
    );
    let block = |asks: &[Ask]| {
        asks.iter()
            .filter_map(|a| match a {
                Ask::Shown { from, .. } => Some(*from),
                _ => None,
            })
            .collect::<Vec<u32>>()
    };
    let is_select = |asks: &[Ask]| asks.iter().any(|a| matches!(a, Ask::Select { .. }));
    assert_eq!(block(&h.tick(2.2)), [0]);
    // The first block comes: the node 250 is not known, so the pick does not go on.
    shown(
        &mut h,
        &[(0, None), (1, Some((2, 1))), (2, None), (3, None)],
    );
    let asks = h.tick(2.3);
    assert!(!is_select(&asks), "{asks:?}");
    assert_eq!(block(&asks), [200], "the next block is asked");
    shown(&mut h, &[(250, Some((2, 1)))]);
    let asks = h.tick(2.4);
    assert!(
        asks.contains(&Ask::Select {
            cid: CID.into(),
            params: json!({"op": "set", "nodes": [1]})
        }),
        "{asks:?}"
    );
}

#[test]
fn a_click_on_a_cell_selects_the_hierarchy_of_its_cluster() {
    let mut h = model();
    tree3(&mut h);
    // The cell is in node 4 below a (1) below the top (0). a is coloured: its cluster is a.
    set_state(&mut h, state(1, &[(1, 2, false)], &[]));
    h.pick_cell(77, false);
    let asks = h.tick(2.0);
    let ask = Ask::Owner {
        cid: CID.into(),
        row: 77,
        why: Why::Pick(false),
    };
    assert!(asks.contains(&ask), "{asks:?}");
    let chain = vec![
        node(0, "top", None, 0, 3, 1000),
        node(1, "a", Some(0), 1, 2, 600),
        node(4, "a1", Some(1), 2, 0, 400),
    ];
    h.apply(
        2.1,
        CID,
        Answer {
            ask,
            reply: Reply::Chain(chain.clone()),
        },
    );
    // The colours of the chain are asked first; the pick waits for them.
    let asks = h.tick(2.15);
    assert!(
        asks.iter().any(|a| matches!(a, Ask::Shown { from: 0, .. })),
        "{asks:?}"
    );
    assert!(!asks.iter().any(|a| matches!(a, Ask::Select { .. })));
    shown(&mut h, &[(0, None), (1, Some((2, 1))), (4, Some((2, 1)))]);
    assert!(h.tick(2.2).contains(&Ask::Select {
        cid: CID.into(),
        params: json!({"op": "set", "nodes": [1]})
    }));
    assert!(h.open.contains(&1), "the tree opens to the hierarchy");
    // Cmd-click adds.
    let ask = Ask::Owner {
        cid: CID.into(),
        row: 77,
        why: Why::Pick(true),
    };
    h.apply(
        2.3,
        CID,
        Answer {
            ask,
            reply: Reply::Chain(chain.clone()),
        },
    );
    assert!(h.tick(2.4).contains(&Ask::Select {
        cid: CID.into(),
        params: json!({"op": "add", "nodes": [1]})
    }));
    // Where no colour reaches, the hierarchy below the top is picked.
    set_state(&mut h, state(2, &[], &[]));
    let ask = Ask::Owner {
        cid: CID.into(),
        row: 5,
        why: Why::Pick(false),
    };
    h.apply(
        2.5,
        CID,
        Answer {
            ask,
            reply: Reply::Chain(chain),
        },
    );
    shown(&mut h, &[(0, None), (1, None), (4, None)]);
    assert!(h.tick(2.6).contains(&Ask::Select {
        cid: CID.into(),
        params: json!({"op": "set", "nodes": [1]})
    }));
    // A cell of the top itself is the top.
    let ask = Ask::Owner {
        cid: CID.into(),
        row: 6,
        why: Why::Pick(false),
    };
    h.apply(
        2.7,
        CID,
        Answer {
            ask,
            reply: Reply::Chain(vec![node(0, "top", None, 0, 3, 1000)]),
        },
    );
    assert!(h.tick(2.8).contains(&Ask::Select {
        cid: CID.into(),
        params: json!({"op": "set", "nodes": [0]})
    }));
}

/// I1: a click waits for the colours of its chain; a hover of another cell whose chain also waits
/// does not replace it, and the click selects once the colours come.
#[test]
fn a_hover_while_a_click_waits_for_its_colours_does_not_lose_the_click() {
    let mut h = model();
    tree3(&mut h);
    set_state(&mut h, state(1, &[(1, 2, false)], &[]));
    let pick = Ask::Owner {
        cid: CID.into(),
        row: 77,
        why: Why::Pick(false),
    };
    h.apply(
        2.1,
        CID,
        Answer {
            ask: pick,
            reply: Reply::Chain(vec![
                node(0, "top", None, 0, 3, 1000),
                node(1, "a", Some(0), 1, 2, 600),
                node(4, "a1", Some(1), 2, 0, 400),
            ]),
        },
    );
    // The pointer moves to a cell of b before the colours arrive.
    h.hover_cell(Some(88));
    h.apply(
        2.2,
        CID,
        Answer {
            ask: Ask::Owner {
                cid: CID.into(),
                row: 88,
                why: Why::Hover,
            },
            reply: Reply::Chain(vec![
                node(0, "top", None, 0, 3, 1000),
                node(2, "b", Some(0), 1, 0, 300),
            ]),
        },
    );
    assert!(!h.tick(2.25).iter().any(|a| matches!(a, Ask::Select { .. })));
    shown(
        &mut h,
        &[(0, None), (1, Some((2, 1))), (4, Some((2, 1))), (2, None)],
    );
    assert!(
        h.tick(2.3).contains(&Ask::Select {
            cid: CID.into(),
            params: json!({"op": "set", "nodes": [1]})
        }),
        "the click is not lost"
    );
    assert_eq!(h.hover, Some((88, 2)), "and the hover is shown too");
}

#[test]
fn the_cell_under_the_pointer_is_asked_for_once_and_only_its_answer_is_kept() {
    let mut h = model();
    tree3(&mut h);
    h.hover_cell(Some(9));
    h.hover_cell(Some(9));
    let asks: Vec<Ask> = h
        .tick(2.0)
        .into_iter()
        .filter(|a| matches!(a, Ask::Owner { .. }))
        .collect();
    assert_eq!(
        asks,
        [Ask::Owner {
            cid: CID.into(),
            row: 9,
            why: Why::Hover
        }]
    );
    // The pointer moved on before the answer: it is dropped.
    h.hover_cell(Some(10));
    h.apply(
        2.1,
        CID,
        Answer {
            ask: asks[0].clone(),
            reply: Reply::Chain(vec![node(0, "top", None, 0, 3, 1000)]),
        },
    );
    assert_eq!(h.hover, None);
    let ask = Ask::Owner {
        cid: CID.into(),
        row: 10,
        why: Why::Hover,
    };
    h.apply(
        2.2,
        CID,
        Answer {
            ask,
            reply: Reply::Chain(vec![
                node(0, "top", None, 0, 3, 1000),
                node(1, "a", Some(0), 1, 2, 600),
            ]),
        },
    );
    shown(&mut h, &[(0, None), (1, None)]);
    assert_eq!(h.hover, Some((10, 1)));
    h.hover_cell(None);
    assert_eq!(h.hover, None);
}

#[test]
fn the_legend_at_fit_gives_shares_and_in_view_the_cells_of_the_hierarchies_in_it() {
    let mut h = model();
    tree3(&mut h);
    assert_eq!(h.legend(None, true), None, "nothing coloured");
    let mut s = state(1, &[(1, 0, false), (2, 5, false), (3, 6, true)], &[]);
    s.depth = Some(1);
    s.colours[0].share = 60.0;
    s.colours[0].path = "alpha".into();
    s.colours[1].share = 30.0;
    s.colours[1].path = "beta".into();
    s.colours[1].bbox = Some([5_000, 5_000, 6_000, 6_000]);
    s.colours[0].bbox = Some([0, 0, 100, 100]);
    set_state(&mut h, s);
    let l = h.legend(Some([0, 0, 200, 200]), true).unwrap();
    assert_eq!(l.subtitle, "depth 1");
    assert_eq!(
        l.rows,
        [
            (0, "alpha".to_owned(), "60.0%".to_owned()),
            (5, "beta".to_owned(), "30.0%".to_owned())
        ],
        "a hidden colour is not listed"
    );
    assert_eq!(
        l.own,
        Some(("top (own cells)".to_owned(), "10.0%".to_owned()))
    );
    // Zoomed in: only what meets the view, with cells.
    let l: Legend = h.legend(Some([0, 0, 200, 200]), false).unwrap();
    assert_eq!(l.subtitle, "in view");
    assert_eq!(l.rows, [(0, "alpha".to_owned(), "10".to_owned())]);
    assert!(l.own.is_none());
}

#[test]
fn the_text_of_the_tree_and_the_more_menu_actions() {
    let mut h = model();
    tree3(&mut h);
    let text = h.as_text();
    assert_eq!(text.lines().count(), 4);
    assert!(
        text.starts_with("top m_top 1000 cells 0 macros 2000 um2\n  a "),
        "{text}"
    );
    h.expand_to(2);
    let asks = h.tick(3.0);
    assert!(
        asks.iter()
            .any(|a| matches!(a, Ask::Children { node: 1, .. })),
        "a is opened and asked: {asks:?}"
    );
    h.collapse_all();
    assert_eq!(ids(&h.rows()), [0, 1, 2, 3]);
    assert!(h.open.iter().all(|n| *n == 0));
}

/// H6: the timing of the node in Properties is asked only of a ready timer, so reading the card
/// never starts timing; a new build of the timer asks it again.
#[test]
fn the_timing_of_the_card_is_asked_only_of_a_ready_timer() {
    let mut h = model();
    tree3(&mut h);
    set_state(&mut h, state(1, &[], &[1]));
    h.tick(2.0);
    let n = node(1, "a", Some(0), 1, 2, 600);
    h.apply(
        2.1,
        CID,
        Answer {
            ask: Ask::Object {
                cid: CID.into(),
                node: 1,
            },
            reply: Reply::Object(Box::new(n.clone()), vec![n]),
        },
    );
    let slack_asked = |asks: &[Ask]| asks.iter().any(|a| matches!(a, Ask::Slack { .. }));
    for t in 0..20 {
        let asks = h.tick(2.2 + f64::from(t));
        assert!(!slack_asked(&asks), "no timer, no ask: {asks:?}");
    }
    assert_eq!(h.slack, None);
    h.sync_timer(Some(4));
    assert!(slack_asked(&h.tick(30.0)), "a ready timer is asked");
    let s = Slack {
        node: 1,
        setup: Check::default(),
        hold: Check::default(),
    };
    h.apply(
        30.1,
        CID,
        Answer {
            ask: Ask::Slack {
                cid: CID.into(),
                node: 1,
            },
            reply: Reply::Slack(s),
        },
    );
    assert!(!slack_asked(&h.tick(31.0)));
    h.sync_timer(Some(5));
    assert_eq!(h.slack, None, "the answer of another build is dropped");
    assert!(slack_asked(&h.tick(32.0)), "another build is asked again");
    h.sync_timer(None);
    assert_eq!(h.slack, None);
    assert!(!slack_asked(&h.tick(40.0)));
}

/// The answer to a page of coloured rows after `after`.
fn colour_page(h: &mut Hier, after: u32, page: ColourWire) {
    h.apply(
        0.5,
        CID,
        Answer {
            ask: Ask::ColourPage {
                cid: CID.into(),
                after,
            },
            reply: Reply::Colour(page),
        },
    );
}

/// The colours of shown nodes of older versions are dropped when a new version comes: the map
/// keeps the version on screen and the new one, never every node ever shown.
#[test]
fn the_colours_of_old_versions_are_dropped() {
    let mut h = model();
    tree3(&mut h);
    set_state(&mut h, state(1, &[(1, 2, false)], &[]));
    shown(&mut h, &[(1, Some((2, 1))), (4, Some((2, 1)))]);
    set_state(&mut h, state(2, &[(2, 3, false)], &[]));
    shown(&mut h, &[(2, Some((3, 2)))]);
    assert_eq!(
        h.shown.len(),
        3,
        "version 1 stays on screen until 2 is known"
    );
    set_state(&mut h, state(3, &[], &[]));
    assert!(
        h.shown.values().all(|e| e.0 >= 2),
        "version 1 is gone: {:?}",
        h.shown
    );
}

/// A page of coloured rows of a newer version than the window has asks for the state at once and
/// no page until it comes, instead of asking the page again every frame.
#[test]
fn a_page_of_a_newer_version_polls_and_waits() {
    let mut h = model();
    tree3(&mut h);
    let mut s = state(1, &[(1, 2, false)], &[]);
    s.next = Some(1);
    s.colours_total = 600;
    set_state(&mut h, s);
    h.layer_rows = 100;
    // No poll is due.
    h.last_poll = 5.0;
    let asks = h.tick(5.0);
    assert!(
        asks.iter().any(|a| matches!(a, Ask::ColourPage { .. })),
        "{asks:?}"
    );
    colour_page(&mut h, 1, state(2, &[(3, 4, false)], &[]));
    let asks = h.tick(5.1);
    assert!(
        asks.iter().any(|a| matches!(a, Ask::Colour { .. })),
        "the state is polled at once: {asks:?}"
    );
    assert!(
        !asks.iter().any(|a| matches!(a, Ask::ColourPage { .. })),
        "and no page while it is on its way: {asks:?}"
    );
}

/// N4: the legend and the labels of the clusters read every coloured row the window has, the
/// pages after the first included.
#[test]
fn the_legend_reads_the_pages_after_the_first() {
    let mut h = model();
    tree3(&mut h);
    let mut s = state(1, &[(1, 2, false)], &[]);
    s.next = Some(1);
    set_state(&mut h, s);
    colour_page(&mut h, 1, state(1, &[(600, 4, false)], &[]));
    let legend = h.legend(None, false).expect("a legend");
    assert!(
        legend.rows.iter().any(|r| r.1 == "p600"),
        "a row of the second page: {:?}",
        legend.rows
    );
    assert_eq!(h.loaded_colour_rows().count(), 2);
}

/// H6 through the window's own tick (`Connected::pump`): the card follows the timer only once
/// the timing state says `ready`; a build of a timer that has not run is not taken.
#[test]
fn the_window_gives_the_card_the_build_of_a_ready_timer_only() {
    let (mut c, _dir, _running) =
        crate::timing::tests::connected_with(sc_server::testing::write_hier_checkpoint);
    crate::testwait::until("the timing state and the top", || {
        c.pump();
        (c.timing.state.is_some() && c.hier.top.is_some()).then_some(())
    });
    assert!(c.timing.state.is_some(), "the timing state came");
    c.timing.state = Some(crate::timing::wire::StateWire {
        state: "not_run".into(),
        build: Some(3),
        ..crate::timing::wire::StateWire::default()
    });
    c.pump();
    assert_eq!(
        c.hier.timer, None,
        "a timer that has not run gives no build"
    );
    c.timing.state = Some(crate::timing::wire::StateWire {
        state: "ready".into(),
        build: Some(3),
        ..crate::timing::wire::StateWire::default()
    });
    c.pump();
    assert_eq!(c.hier.timer, Some(3), "a ready timer gives its build");
}
