//! The model of the Clock Tree panel without a window: what it asks and when, what it drops, and
//! how it follows the selection.

#![allow(
    clippy::assert_is_empty,
    reason = "a model asked again: an empty list of asks is the assertion"
)]

use serde_json::json;

use super::wire::{Answer, Ask, Reply, Report};
use super::{BUSY_SECS, ClockTree, Mode};

const CID: &str = "cid-a";

fn tree_json(tree: u32) -> serde_json::Value {
    json!({"tree": tree, "root": "clk_i", "clocks": ["clk_i"], "levels": 3, "sinks": 10,
           "gates": 1, "buffers": 4, "inverters": 0})
}

fn report(v: serde_json::Value) -> Reply {
    Reply::Report(Box::new(serde_json::from_value::<Report>(v).unwrap()))
}

fn cut_json(sel_state: &str) -> serde_json::Value {
    let node = |n: u32, parent: Option<u32>, role: &str, state: &str, pin: &str| {
        json!({"node": n, "tree": 0, "local": n, "parent": parent, "role": role, "level": 0, "at": [10 * n, 20 * n],
               "pin": pin, "instance": pin.rsplit_once('/').map(|x| x.0), "cell": "c", "state": state, "children": 2,
               "arrival": {"late_rise": 100.0}, "slew": null,
               "agg": {"bbox": [1, 2, 3, 4], "sinks": 7, "buffers": 1, "inverters": 0, "gates": 0,
                       "min": {}, "max": {"late_rise": 200.0}},
               "ticks": null})
    };
    json!({"trees": [], "cut": {"total": 5, "nodes": [
        node(0, None, "root", "open", "clk_i"),
        node(1, Some(0), "buffer", sel_state, "u/b1/A"),
        node(2, Some(0), "gate", "driver", "u/g2/CLK")]}})
}

/// A model that is on screen, with the timer of build 3 ready.
fn ready() -> ClockTree {
    let mut ct = ClockTree::new(CID);
    ct.sync_build(Some(3));
    ct.touch(10.0);
    ct
}

fn answer(ct: &mut ClockTree, now: f64, ask: Ask, reply: Reply) {
    ct.apply(now, CID, Answer { ask, reply });
}

fn trees_ask() -> Ask {
    Ask::Trees {
        cid: CID.into(),
        build: 3,
    }
}

#[test]
fn nothing_is_asked_before_the_timer_is_ready_or_while_the_panel_is_hidden() {
    let mut ct = ClockTree::new(CID);
    ct.touch(10.0);
    assert!(ct.tick(10.0, true).is_empty(), "no build yet");
    ct.sync_build(Some(3));
    assert!(ct.tick(10.0, false).is_empty(), "timer not ready");
    // Not drawn for two seconds: nothing.
    assert!(ct.tick(12.6, true).is_empty());
    assert_eq!(ct.tick(10.5, true), vec![trees_ask()]);
    // One request of a kind at a time.
    assert!(ct.tick(10.6, true).is_empty());
}

#[test]
fn counting_for_the_layers_tab_asks_the_list_of_the_trees_once_and_nothing_else() {
    // The panel is not drawn; the Layers tab counts the trees.
    let mut ct = ClockTree::new(CID);
    ct.sync_build(Some(3));
    ct.want_count(10.0);
    assert_eq!(ct.tick(10.0, true), vec![trees_ask()]);
    answer(
        &mut ct,
        10.1,
        trees_ask(),
        report(json!({"trees": [tree_json(0), tree_json(1)]})),
    );
    // Every frame of the next seconds: no tree, no cut, no second list.
    for k in 0..40 {
        let now = 10.2 + f64::from(k) * 0.016;
        ct.want_count(now);
        assert!(ct.tick(now, true).is_empty(), "frame {k}");
    }
    // The list is asked again only for another build of the timer.
    ct.sync_build(Some(4));
    ct.want_count(11.0);
    assert_eq!(
        ct.tick(11.0, true),
        vec![Ask::Trees {
            cid: CID.into(),
            build: 4
        }]
    );
    // Once the counting stops, nothing is asked at all.
    let mut idle = ClockTree::new(CID);
    idle.sync_build(Some(3));
    idle.want_count(10.0);
    assert!(idle.tick(12.0, true).is_empty());
}

#[test]
fn the_trees_then_the_tree_and_its_cut_are_asked_in_turn() {
    let mut ct = ready();
    assert_eq!(ct.tick(10.0, true), vec![trees_ask()]);
    answer(
        &mut ct,
        10.1,
        trees_ask(),
        report(json!({"trees": [tree_json(0), tree_json(1)]})),
    );
    let asks = ct.tick(10.2, true);
    assert_eq!(
        asks,
        vec![
            Ask::Tree {
                cid: CID.into(),
                build: 3,
                tree: 0
            },
            Ask::Cut {
                cid: CID.into(),
                build: 3,
                tree: 0,
                expand: vec![],
                collapse: vec![]
            },
        ]
    );
    answer(
        &mut ct,
        10.3,
        asks[1].clone(),
        report(cut_json("collapsed")),
    );
    assert_eq!(ct.cut.as_ref().unwrap().nodes.len(), 3);
    // The cut is not asked again while nothing changed.
    assert!(
        ct.tick(10.4, true)
            .iter()
            .all(|a| !matches!(a, Ask::Cut { .. }))
    );
    // Opening a node asks for a cut with it, and the old cut stays on screen meanwhile.
    ct.expand(1);
    let asks = ct.tick(10.5, true);
    assert!(asks.contains(&Ask::Cut {
        cid: CID.into(),
        build: 3,
        tree: 0,
        expand: vec![1],
        collapse: vec![]
    }));
    assert!(ct.cut.is_some());
    // Closing it takes it from the opened and puts it in the closed.
    ct.collapse(1);
    assert!(ct.expanded.is_empty() && ct.collapsed.contains(&1));
}

#[test]
fn an_answer_of_another_content_id_or_build_or_tree_is_dropped() {
    let mut ct = ready();
    let _ = ct.tick(10.0, true);
    ct.apply(
        10.1,
        "cid-b",
        Answer {
            ask: trees_ask(),
            reply: report(json!({"trees": [tree_json(0)]})),
        },
    );
    assert!(ct.trees.is_none(), "another content id on screen");
    let other_build = Ask::Trees {
        cid: CID.into(),
        build: 4,
    };
    answer(
        &mut ct,
        10.1,
        other_build,
        report(json!({"trees": [tree_json(0)]})),
    );
    assert!(ct.trees.is_none(), "another build");
    answer(
        &mut ct,
        10.2,
        trees_ask(),
        report(json!({"trees": [tree_json(0), tree_json(1)]})),
    );
    assert_eq!(ct.trees.as_ref().unwrap().len(), 2);
    // A cut for the tree that was selected before is not the cut wanted now.
    let stale = Ask::Cut {
        cid: CID.into(),
        build: 3,
        tree: 0,
        expand: vec![],
        collapse: vec![],
    };
    ct.select_tree(1);
    answer(&mut ct, 10.3, stale, report(cut_json("open")));
    assert!(ct.cut.is_none());
}

#[test]
fn a_new_build_clears_what_was_loaded_and_asks_again() {
    let mut ct = ready();
    let _ = ct.tick(10.0, true);
    answer(
        &mut ct,
        10.1,
        trees_ask(),
        report(json!({"trees": [tree_json(0)]})),
    );
    assert!(ct.trees.is_some());
    ct.sync_build(Some(4));
    assert!(ct.trees.is_none() && ct.cut.is_none() && ct.detail.is_none());
    assert_eq!(
        ct.tick(10.2, true),
        vec![Ask::Trees {
            cid: CID.into(),
            build: 4
        }]
    );
    // The same build again changes nothing.
    answer(
        &mut ct,
        10.3,
        Ask::Trees {
            cid: CID.into(),
            build: 4,
        },
        report(json!({"trees": [tree_json(0)]})),
    );
    ct.sync_build(Some(4));
    assert!(ct.trees.is_some());
    // Another content id starts over but keeps the switches.
    ct.mode = Mode::Both;
    ct.sync_cid("cid-b");
    assert!(ct.trees.is_none());
    assert_eq!(ct.mode, Mode::Both);
}

#[test]
fn a_busy_server_is_asked_again_after_a_growing_pause_and_a_failure_after_a_longer_one() {
    // The pauses double up to four times the base.
    let mut ct = ready();
    let mut pauses = Vec::new();
    let mut t = 10.0;
    for _ in 0..5 {
        let _ = ct.tick(t, true);
        answer(&mut ct, t, trees_ask(), Reply::Busy);
        let mut u = t;
        ct.touch(u);
        while ct.tick(u, true).is_empty() {
            u += 0.01;
            // The panel is drawn every frame while it waits.
            ct.touch(u);
        }
        pauses.push(u - t);
        // `tick` marked it in flight; the next answer frees it.
        t = u;
    }
    let near = |a: f64, b: f64| (a - b).abs() < 0.05;
    assert!(
        near(pauses[0], BUSY_SECS) && near(pauses[1], 2.0 * BUSY_SECS),
        "{pauses:?}"
    );
    assert!(
        near(pauses[2], 4.0 * BUSY_SECS) && near(pauses[3], 4.0 * BUSY_SECS),
        "{pauses:?}"
    );
    // A failure keeps its message and waits longer than a busy answer.
    let mut ct = ready();
    let _ = ct.tick(10.0, true);
    answer(&mut ct, 10.0, trees_ask(), Reply::Failed("boom".into()));
    assert_eq!(ct.error.as_deref(), Some("boom"));
    ct.touch(12.0);
    assert!(ct.tick(12.0, true).is_empty());
    ct.touch(13.5);
    assert!(!ct.tick(13.5, true).is_empty());
    // The next good answer clears it.
    answer(
        &mut ct,
        13.6,
        trees_ask(),
        report(json!({"trees": [tree_json(0)]})),
    );
    assert!(ct.error.is_none());
}

#[test]
fn the_selection_asks_for_its_subtree_and_a_gate_for_its_enable_and_drops_them_with_it() {
    let mut ct = ready();
    let _ = ct.tick(10.0, true);
    answer(
        &mut ct,
        10.1,
        trees_ask(),
        report(json!({"trees": [tree_json(0)]})),
    );
    let asks = ct.tick(10.2, true);
    let cut = asks
        .iter()
        .find(|a| matches!(a, Ask::Cut { .. }))
        .unwrap()
        .clone();
    answer(&mut ct, 10.3, cut, report(cut_json("open")));
    // A buffer: the subtree only.
    ct.select(Some(1));
    let asks = ct.tick(10.4, true);
    assert!(asks.contains(&Ask::Sub {
        cid: CID.into(),
        build: 3,
        tree: 0,
        node: 1
    }));
    assert!(asks.iter().all(|a| !matches!(a, Ask::Gate { .. })));
    // A gate: the subtree and its enable.
    ct.select(Some(2));
    assert!(ct.sub.is_none());
    let gate = Ask::Gate {
        cid: CID.into(),
        build: 3,
        tree: 0,
        node: 2,
        at: (0, 2),
    };
    let asks = ct.tick(10.5, true);
    assert!(asks.contains(&gate));
    // The answer is kept for the node it names, whatever is selected now.
    ct.select(Some(1));
    let enable = super::wire::Enable {
        pin: "GATE".into(),
        net: Some("en".into()),
        test_pin: None,
        test_net: None,
    };
    answer(
        &mut ct,
        10.7,
        gate.clone(),
        Reply::Enable(Some(enable.clone())),
    );
    assert_eq!(ct.enables.get(&2), Some(&Some(enable)));
    // It is not asked again.
    ct.select(Some(2));
    assert!(
        ct.tick(10.8, true)
            .iter()
            .all(|a| !matches!(a, Ask::Gate { .. }))
    );
}

#[test]
fn the_gate_under_the_pointer_is_asked_for_after_a_dwell_and_shown_over_the_selection() {
    let mut ct = ready();
    let _ = ct.tick(10.0, true);
    answer(
        &mut ct,
        10.1,
        trees_ask(),
        report(json!({"trees": [tree_json(0)]})),
    );
    let cut = ct
        .tick(10.2, true)
        .into_iter()
        .find(|a| matches!(a, Ask::Cut { .. }))
        .unwrap();
    answer(&mut ct, 10.3, cut, report(cut_json("open")));
    // Node 1 is a buffer: hovering it asks nothing. Node 2 is the gate.
    ct.set_hover(Some(1), 10.4);
    assert!(
        ct.tick(10.6, true)
            .iter()
            .all(|a| !matches!(a, Ask::Gate { .. }))
    );
    assert!(ct.gate_shown().is_none());
    ct.set_hover(Some(2), 10.7);
    // Not before the pointer rested.
    assert!(
        ct.tick(10.75, true)
            .iter()
            .all(|a| !matches!(a, Ask::Gate { .. }))
    );
    assert_eq!(ct.gate_shown().map(|n| n.node), Some(2));
    let asks = ct.tick(10.9, true);
    assert!(asks.contains(&Ask::Gate {
        cid: CID.into(),
        build: 3,
        tree: 0,
        node: 2,
        at: (0, 2)
    }));
    // Leaving the node lets the selection show again; with none, no card.
    ct.set_hover(None, 11.0);
    assert!(ct.gate_shown().is_none());
    ct.select(Some(2));
    assert_eq!(ct.gate_shown().map(|n| n.node), Some(2));
    ct.set_hover(Some(1), 11.1);
    assert_eq!(
        ct.gate_shown().map(|n| n.node),
        Some(2),
        "a hovered buffer keeps the selected gate"
    );
}

#[test]
fn zoom_to_the_subtree_gives_its_box_once_and_selecting_another_tree_starts_the_view_over() {
    let mut ct = ready();
    let _ = ct.tick(10.0, true);
    answer(
        &mut ct,
        10.1,
        trees_ask(),
        report(json!({"trees": [tree_json(0), tree_json(1)]})),
    );
    let asks = ct.tick(10.2, true);
    let cut = asks
        .iter()
        .find(|a| matches!(a, Ask::Cut { .. }))
        .unwrap()
        .clone();
    answer(&mut ct, 10.3, cut, report(cut_json("open")));
    ct.zoom_to_selection();
    assert_eq!(ct.take_zoom(), None, "nothing selected");
    ct.select(Some(1));
    ct.zoom_to_selection();
    assert_eq!(ct.take_zoom(), Some([1, 2, 3, 4]));
    assert_eq!(ct.take_zoom(), None);
    ct.camera.fit = false;
    ct.expand(1);
    ct.select_tree(1);
    assert!(ct.camera.fit && ct.sel.is_none() && ct.expanded.is_empty() && ct.cut.is_none());
    // The same tree again changes nothing.
    ct.camera.fit = false;
    ct.select_tree(1);
    assert!(!ct.camera.fit);
}

#[test]
fn the_modes_say_which_sides_are_drawn_and_round_trip_through_the_control() {
    assert_eq!(Mode::Both.sides().len(), 2);
    assert_eq!(Mode::Early.sides(), &[super::Side::Early]);
    for m in [Mode::Early, Mode::Late, Mode::Both] {
        assert_eq!(Mode::of_index(m.index()), m);
    }
}

/// A click on a glyph or a slot and a chevron of the subtree rows are one state: a node that is
/// open closes, one that is closed opens, and closing forgets what was opened below it.
#[test]
fn one_state_opens_and_closes_a_node_from_every_place() {
    let mut ct = ready();
    let asks = ct.tick(10.1, true);
    assert!(!asks.is_empty());
    let node = |n: u32, parent: Option<u32>, state: &str| {
        json!({"node": n, "tree": 0, "local": n, "parent": parent, "role": "buffer", "level": 0,
               "at": [0, 0], "pin": format!("u/b{n}/A"), "instance": format!("u/b{n}"), "cell": "c", "state": state, "children": 1,
               "arrival": {"late_rise": 100.0}, "slew": null,
               "agg": {"bbox": [0, 0, 1, 1], "sinks": 4, "buffers": 1, "inverters": 0, "gates": 0,
                       "min": {}, "max": {}},
               "ticks": null})
    };
    let set = |ct: &mut ClockTree, states: [&str; 3]| {
        ct.cut = Some(
            serde_json::from_value::<Report>(json!({"cut": {"total": 3, "nodes": [
                node(0, None, states[0]), node(1, Some(0), states[1]), node(2, Some(1), states[2])]}}))
            .unwrap()
            .cut
            .unwrap(),
        );
    };
    // A closed node opens: it is asked to be expanded and no longer asked to be closed.
    set(&mut ct, ["open", "collapsed", "leaf"]);
    ct.collapse(1);
    assert!(ct.collapsed.contains(&1));
    ct.toggle(1);
    assert!(ct.expanded.contains(&1) && !ct.collapsed.contains(&1));
    // An open node closes, and what was opened below it is forgotten.
    set(&mut ct, ["open", "open", "open"]);
    ct.expand(2);
    ct.toggle(1);
    assert!(ct.collapsed.contains(&1));
    assert!(
        !ct.expanded.contains(&1) && !ct.expanded.contains(&2),
        "{:?}",
        ct.expanded
    );
    // The sibling above is untouched.
    assert!(!ct.collapsed.contains(&0));
}

/// The Clock Tree tab starts the timer it reads: drawn while the timer of the view has not run,
/// it makes the timing model ask for the summary, the request that starts the served timer.
#[test]
fn the_clock_tree_tab_starts_a_timer_that_has_not_run() {
    let (mut c, _dir, _running) = crate::timing::tests::connected();
    let cid = c.cid();
    let st = c.timing.tick(0.0);
    assert_eq!(st, vec![crate::timing::Ask::State { cid: cid.clone() }]);
    c.timing.apply(
        0.0,
        &cid,
        crate::timing::Answer {
            ask: st[0].clone(),
            reply: crate::timing::Reply::State(crate::timing::StateWire {
                state: "not_run".into(),
                ..crate::timing::StateWire::default()
            }),
        },
    );
    // Hidden: nothing starts it.
    assert!(
        !c.timing
            .tick(0.5)
            .iter()
            .any(|a| matches!(a, crate::timing::Ask::Summary { .. }))
    );
    c.clock = 1.0;
    let ctx = egui::Context::default();
    let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
        super::view::panel(ui, &mut c);
    });
    out.textures_delta.clear();
    assert_eq!(
        c.timing.tick(1.0),
        vec![crate::timing::Ask::Summary { cid }]
    );
}

/// The card of the selected clock is a table like every other key and value table: its heading
/// row and its rows, and no border around it.
#[test]
fn the_card_of_the_selected_clock_draws_no_border() {
    fn walk(s: &egui::Shape, texts: &mut Vec<(String, egui::Rect)>, strokes: &mut Vec<egui::Rect>) {
        match s {
            egui::Shape::Text(t) => texts.push((
                t.galley.job.text.clone(),
                t.galley.rect.translate(t.pos.to_vec2()),
            )),
            egui::Shape::Rect(r) if r.stroke.width > 0.0 && r.stroke.color.a() > 0 => {
                strokes.push(r.rect);
            }
            egui::Shape::Vec(v) => v.iter().for_each(|x| walk(x, texts, strokes)),
            _ => {}
        }
    }
    let (mut c, _dir, _running) = crate::timing::tests::connected();
    c.timing.state = Some(crate::timing::StateWire {
        state: "ready".into(),
        build: Some(3),
        ..crate::timing::StateWire::default()
    });
    c.ctree.sync_build(Some(3));
    c.ctree.trees = Some(
        serde_json::from_value::<Report>(json!({"trees": [
            {"tree": 0, "root": "clk_i", "clocks": ["clk"], "levels": 3, "sinks": 120, "gates": 2,
             "buffers": 9, "inverters": 0},
            {"tree": 1, "root": "jtag_i", "clocks": ["tck"], "levels": 1, "sinks": 4, "gates": 0,
             "buffers": 0, "inverters": 0}]}))
        .unwrap()
        .trees,
    );
    let ctx = egui::Context::default();
    let (mut texts, mut strokes) = (Vec::new(), Vec::new());
    for _ in 0..2 {
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(420.0, 700.0),
                )),
                ..egui::RawInput::default()
            },
            |ui| super::view::panel(ui, &mut c),
        );
        out.textures_delta.clear();
        texts.clear();
        strokes.clear();
        for s in &out.shapes {
            walk(&s.shape, &mut texts, &mut strokes);
        }
    }
    let title = texts
        .iter()
        .find(|t| t.0 == "clk")
        .map(|t| t.1)
        .expect("the heading of the selected clock is drawn");
    assert!(
        texts.iter().any(|t| t.0 == "tck"),
        "the other clock is a row"
    );
    for r in &strokes {
        assert!(
            !r.contains_rect(title),
            "a border {r:?} is drawn around the card of the selected clock"
        );
    }
}
