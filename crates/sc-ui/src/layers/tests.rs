#![allow(
    clippy::cast_possible_truncation,
    reason = "the fixture has eleven layers"
)]

use super::command::Command;
use super::*;
use sc_tiles::Kind;

/// The sky130 stack of the mock-up: li1, mcon, met1, via, met2, via2, met3, via3, met4, via4, met5.
pub(super) fn sky130() -> Inputs {
    let metals = ["li1", "met1", "met2", "met3", "met4", "met5"];
    let order = [
        "li1", "mcon", "met1", "via", "met2", "via2", "met3", "via3", "met4", "via4", "met5",
    ];
    let mut tech = Vec::new();
    let mut below = None;
    for (g, name) in order.iter().enumerate() {
        let cut = !metals.contains(name);
        let rank = metals.iter().position(|m| m == name);
        tech.push(TechIn {
            group: g as u16,
            name: (*name).into(),
            cut,
            horizontal: rank.map(|r| r % 2 == 1),
            tier: rank.map_or(1, |r| (r * 3 / metals.len()) as u8),
            key: rank.map(|r| r as u8 + 1),
            below: if cut { below } else { None },
            kinds: if cut {
                vec![(Kind::Vias, Some(10)), (Kind::Obstructions, Some(0))]
            } else {
                vec![
                    (Kind::Pins, Some(5)),
                    (Kind::Wires, Some(7)),
                    (Kind::Obstructions, Some(1)),
                ]
            },
            bytes: Some(1000 * (g as u64 + 1)),
        });
        if !cut {
            below = Some(g as u16);
        }
    }
    Inputs {
        tech,
        place: vec![(Kind::Rows, Some(10)), (Kind::Instances, Some(20))],
    }
}

fn st() -> LayerState {
    LayerState::new(&sky130())
}

const M: Mods2 = Mods2 {
    shift: false,
    alt: false,
};
const SHIFT: Mods2 = Mods2 {
    shift: true,
    alt: false,
};
const ALT: Mods2 = Mods2 {
    shift: false,
    alt: true,
};

fn v(s: &LayerState, id: &str) -> bool {
    s.item(id).unwrap().v
}

#[test]
fn default_state_is_placement_on_and_selectable_and_technology_off() {
    let s = st();
    assert_eq!(s.preset.as_deref(), Some("Placement"));
    for i in &s.group(GroupId::Placement).items {
        assert!(i.v && i.s, "{}", i.id);
    }
    assert!(s.group(GroupId::Technology).items.iter().all(|i| !i.v));
    let p = s.project();
    assert!(p.tech_on.is_empty(), "only placement tiles are fetched");
    assert!(p.mask[crate::tiles::slot_of(Kind::Instances).unwrap()]);
}

#[test]
fn click_toggles_a_row_and_clears_the_preset() {
    let mut s = st();
    s.click("t.met1", Col::Visible, M);
    assert!(v(&s, "t.met1"));
    assert_eq!(s.preset, None);
    assert_eq!(s.cur.as_deref(), Some("t.met1"));
    s.click("t.met1", Col::Visible, M);
    assert!(!v(&s, "t.met1"));
}

#[test]
fn solo_draws_one_row_and_restore_brings_the_state_back_exactly() {
    let mut s = st();
    s.click("t.met1", Col::Visible, M);
    s.click("t.met2", Col::Visible, M);
    s.click("pl.rows", Col::Selectable, M);
    let before = s.clone();
    s.click("t.met3", Col::Visible, ALT);
    let p = s.project();
    assert_eq!(p.tech_on.iter().copied().collect::<Vec<_>>(), vec![6]);
    for k in [
        Kind::Rows,
        Kind::Blockages,
        Kind::Macros,
        Kind::Instances,
        Kind::IoPins,
        Kind::Pins,
    ] {
        assert!(
            !p.mask[crate::tiles::slot_of(k).unwrap()],
            "{k:?} is suspended by the solo"
        );
    }
    // Alt again restores.
    s.click("t.met3", Col::Visible, ALT);
    assert_eq!(s, before);
    // Esc style restore.
    s.click("t.met3", Col::Visible, ALT);
    s.restore();
    assert_eq!(s, before);
}

#[test]
fn solo_moves_with_alt_on_another_row() {
    let mut s = st();
    s.click("t.met3", Col::Visible, ALT);
    s.click("t.met4", Col::Visible, ALT);
    assert_eq!(s.solo.as_ref().unwrap().id, "t.met4");
}

#[test]
fn a_plain_click_during_solo_ends_it_before_it_applies() {
    let mut s = st();
    s.click("t.met3", Col::Visible, ALT);
    s.click("t.met1", Col::Visible, M);
    assert!(s.solo.is_none());
    assert!(v(&s, "t.met1") && !v(&s, "t.met3"));
}

#[test]
fn shift_applies_the_new_state_of_the_clicked_row_to_the_range_in_visible_order() {
    let mut s = st();
    s.click("t.li1", Col::Visible, M);
    s.click("t.met2", Col::Visible, SHIFT);
    for id in ["t.li1", "t.mcon", "t.met1", "t.via", "t.met2"] {
        assert!(v(&s, id), "{id}");
    }
    assert!(!v(&s, "t.via2"));
    // Backwards, to off.
    s.click("t.met2", Col::Visible, M);
    assert!(!v(&s, "t.met2"));
    s.click("t.li1", Col::Visible, SHIFT);
    assert!(!v(&s, "t.mcon") && !v(&s, "t.met1"));
}

#[test]
fn shift_range_skips_collapsed_groups_and_rows_the_filter_hides() {
    let mut s = st();
    s.click("t.met1", Col::Visible, M);
    s.toggle_open(GroupId::Technology);
    s.click("pl.rows", Col::Visible, M); // off
    s.click("an.fly", Col::Visible, SHIFT);
    assert!(
        v(&s, "t.met1"),
        "collapsed rows are not in the visible order"
    );
    assert!(!v(&s, "pl.pins") && !v(&s, "an.drc"));
}

#[test]
fn a_group_click_toggles_every_row_and_mixed_turns_on() {
    let mut s = st();
    assert_eq!(s.tri(GroupId::Technology, Col::Visible), Tri::Off);
    s.click("t.met1", Col::Visible, M);
    assert_eq!(s.tri(GroupId::Technology, Col::Visible), Tri::Mixed);
    s.click_group(GroupId::Technology, Col::Visible);
    assert_eq!(s.tri(GroupId::Technology, Col::Visible), Tri::On);
    s.click_group(GroupId::Technology, Col::Visible);
    assert_eq!(s.tri(GroupId::Technology, Col::Visible), Tri::Off);
}

#[test]
fn group_selectable_ignores_rows_that_cannot_be_picked() {
    let s = st();
    assert_eq!(s.tri(GroupId::Placement, Col::Selectable), Tri::On);
    assert_eq!(s.tri(GroupId::Analysis, Col::Selectable), Tri::On);
}

#[test]
fn a_hidden_row_is_not_selectable_but_keeps_its_setting() {
    let mut s = st();
    s.click("t.met1", Col::Visible, M);
    s.click("t.met1", Col::Selectable, M);
    assert!(!s.item("t.met1").unwrap().s);
    s.click("t.met1", Col::Visible, M); // hidden
    assert!(!s.pickable(s.item("t.met1").unwrap()));
    s.click("t.met2", Col::Visible, M);
    s.click("t.met2", Col::Visible, M); // hidden again
    assert!(s.item("t.met2").unwrap().s, "the setting stays");
    assert!(!s.pickable(s.item("t.met2").unwrap()));
    s.click("t.met2", Col::Visible, M);
    assert!(s.pickable(s.item("t.met2").unwrap()));
}

#[test]
fn a_row_that_cannot_be_picked_has_no_selectable_setting() {
    let mut s = st();
    s.click("pl.lbl", Col::Selectable, M);
    assert!(!s.pickable(s.item("pl.lbl").unwrap()));
    s.click("an.fly", Col::Selectable, M);
    assert!(s.item("an.fly").unwrap().s);
    assert!(!s.pickable(s.item("an.fly").unwrap()));
}

#[test]
fn number_keys_follow_the_metal_stack_and_toggle_the_cut_above() {
    let mut s = st();
    assert_eq!(s.key_count(), 6);
    assert!(s.key(2, false)); // met1 and the via above it
    assert!(v(&s, "t.met1") && v(&s, "t.via"));
    assert!(!v(&s, "t.mcon"));
    assert!(s.key(2, false));
    assert!(!v(&s, "t.met1") && !v(&s, "t.via"));
    assert!(!s.key(9, false), "no metal has key 9");
    s.key(4, true);
    assert_eq!(s.solo.as_ref().unwrap().id, "t.met3");
}

#[test]
fn filter_matches_layers_kinds_and_rules_and_groups() {
    let mut s = st();
    s.q = "met".into();
    let shown: Vec<String> = s.order();
    assert_eq!(
        shown,
        ["t.met1", "t.met2", "t.met3", "t.met4", "t.met5"],
        "mcon does not contain met"
    );
    // A kind name: rows open with only the matching kinds.
    s.q = "obstr".into();
    let sh = s.shown();
    assert!(
        sh.iter()
            .any(|x| x.id == "t.met1" && x.forced_open() && x.kinds == vec![2])
    );
    assert!(!sh.iter().any(|x| x.id == "pl.rows"));
    // A group title shows all its rows.
    s.q = "placement".into();
    assert_eq!(s.order().len(), 7);
    // A filter overrides collapse.
    s.q = "via".into();
    assert!(s.order().contains(&"t.via2".to_string()));
}

#[test]
fn filter_terms_are_alternatives_and_empty_text_shows_all() {
    let mut s = st();
    s.q = "met1, via".into();
    let o = s.order();
    assert!(o.contains(&"t.met1".to_string()) && o.contains(&"t.via4".to_string()));
    assert!(!o.contains(&"t.met2".to_string()));
    s.q = "  ".into();
    assert!(!s.filtering());
    assert_eq!(s.order().len(), 7 + 11 + 5);
}

#[test]
fn show_n_and_hide_n_act_on_the_matching_rows_only() {
    let mut s = st();
    s.q = "met".into();
    assert_eq!(s.matching().len(), 5);
    s.show_all(true);
    assert!(v(&s, "t.met1") && v(&s, "t.met5"));
    assert!(!v(&s, "t.via") && !v(&s, "t.li1"));
    s.q = "met3".into();
    s.show_all(false);
    assert!(!v(&s, "t.met3") && v(&s, "t.met2"));
    s.q.clear();
    s.show_all(false);
    assert!(s.groups.iter().flat_map(|g| &g.items).all(|i| !i.v));
}

#[test]
fn highlight_ranges_merge_overlaps() {
    let t = filter::terms("me, met");
    assert_eq!(filter::ranges(&t, "met1 met2"), vec![(0, 3), (5, 8)]);
}

fn sv() -> SavedPresets {
    SavedPresets::default()
}

#[test]
fn presets_replace_the_whole_state() {
    let mut s = st();
    s.apply_preset("All", &sv()).unwrap();
    assert!(s.groups.iter().flat_map(|g| &g.items).all(|i| i.v && i.s));
    assert!(s.classes.obstructions);
    s.apply_preset("None", &sv()).unwrap();
    assert!(s.groups.iter().flat_map(|g| &g.items).all(|i| !i.v));
    s.apply_preset("Routing", &sv()).unwrap();
    assert_eq!(s.preset.as_deref(), Some("Routing"));
    assert!(v(&s, "pl.inst") && v(&s, "pl.pins") && v(&s, "pl.mac") && !v(&s, "pl.rows"));
    assert!(v(&s, "t.met1") && s.item("t.met1").unwrap().s);
    assert!(
        !s.item("t.via").unwrap().s,
        "cuts are not selectable in Routing"
    );
    assert!(!s.item("pl.inst").unwrap().s);
    assert_eq!(
        s.classes,
        Classes {
            signal: true,
            power: false,
            obstructions: false
        }
    );
    s.apply_preset("Power grid", &sv()).unwrap();
    let on: Vec<&str> = s
        .group(GroupId::Technology)
        .items
        .iter()
        .filter(|i| i.v)
        .map(|i| i.name.as_str())
        .collect();
    assert_eq!(on, ["met1", "via3", "met4", "via4", "met5"]);
    assert!(v(&s, "pl.rows") && v(&s, "pl.mac") && !v(&s, "pl.inst"));
    assert!(s.classes.power && !s.classes.signal);
    s.apply_preset("Placement", &sv()).unwrap();
    assert!(v(&s, "pl.inst") && !v(&s, "t.met1"));
}

#[test]
fn a_change_after_a_preset_clears_the_highlight_and_an_unknown_preset_is_refused() {
    let mut s = st();
    s.apply_preset("Routing", &sv()).unwrap();
    assert!(s.preset.is_some());
    s.click("t.met5", Col::Visible, M);
    assert_eq!(s.preset, None);
    assert!(s.apply_preset("nope", &sv()).is_none());
    s.apply_preset("Routing", &sv()).unwrap();
    s.set_class("power", true);
    assert_eq!(s.preset, None);
}

#[test]
fn saved_presets_round_trip_and_skip_layers_a_stack_lacks() {
    let mut s = st();
    s.apply_preset("Routing", &sv()).unwrap();
    s.click("t.met1", Col::Selectable, M);
    let mut saved = SavedPresets::default();
    saved.save(s.to_saved("met2 nets")).unwrap();
    let text = saved.text();
    let back = SavedPresets::load(&text);
    assert_eq!(back, saved);
    assert_eq!(back.names(), ["met2 nets"]);
    let mut t = st();
    let notes = t.apply_preset("met2 nets", &back).unwrap();
    assert_eq!(notes, Vec::<String>::new());
    assert_eq!(t.preset.as_deref(), Some("met2 nets"));
    assert_eq!(
        t.group(GroupId::Technology).items,
        s.group(GroupId::Technology).items
    );
    // A stack without met5 and via4 (five routing layers).
    let mut small = sky130();
    small.tech.retain(|x| x.name != "met5" && x.name != "via4");
    let mut u = LayerState::new(&small);
    let notes = u.apply_preset("met2 nets", &back).unwrap();
    assert_eq!(notes.len(), 2, "{notes:?}");
    assert!(
        notes[0].contains("layer via4 is not in this design"),
        "{notes:?}"
    );
    assert!(
        notes[1].contains("layer met5 is not in this design"),
        "{notes:?}"
    );
}

#[test]
fn an_invalid_saved_text_is_kept_verbatim_and_never_overwritten() {
    let bad = r#"{"version":1,"presets":[{"name":"x"}]}"#;
    let mut saved = SavedPresets::load(bad);
    assert!(
        saved
            .problem()
            .unwrap()
            .contains("cannot read saved presets")
    );
    assert_eq!(saved.text(), bad);
    let err = saved.save(st().to_saved("new")).unwrap_err();
    assert!(err.contains("cannot read saved presets"), "{err}");
    saved.remove("x");
    assert_eq!(saved.text(), bad);
    let newer = r#"{"version":2,"presets":[]}"#;
    let s2 = SavedPresets::load(newer);
    assert!(s2.problem().unwrap().contains("version 2"));
    assert_eq!(s2.text(), newer);
}

#[test]
fn saving_refuses_empty_and_built_in_names_and_replaces_by_name() {
    let mut saved = SavedPresets::default();
    let s = st();
    assert!(
        saved
            .save(s.to_saved(" "))
            .unwrap_err()
            .contains("needs a name")
    );
    assert!(
        saved
            .save(s.to_saved("Routing"))
            .unwrap_err()
            .contains("built-in")
    );
    saved.save(s.to_saved("a")).unwrap();
    let mut t = st();
    t.click("t.met1", Col::Visible, M);
    saved.save(t.to_saved("a")).unwrap();
    assert_eq!(saved.names(), ["a"]);
    assert!(
        saved
            .get("a")
            .unwrap()
            .rows
            .iter()
            .any(|r| r.id == "t.met1" && r.v)
    );
    saved.remove("a");
    assert_eq!(saved.names(), Vec::<&str>::new());
    assert_eq!(saved.text(), "");
}

#[test]
fn kinds_switch_independently_and_reach_the_projection() {
    let mut s = st();
    s.click("t.met2", Col::Visible, M);
    s.click_sub("t.met2", 1, Col::Visible); // Wires off
    s.click_sub("t.met2", 0, Col::Selectable); // Pins not selectable
    let p = s.project();
    assert!(p.tech_off.contains(&(4, Kind::Wires)));
    assert!(p.unpick_kinds.contains(&(4, Kind::Pins)));
    assert!(p.tech_on.contains(&4));
}

#[test]
fn fill_and_opacity_reach_the_projection_per_layer() {
    let mut s = st();
    s.click("t.met2", Col::Visible, M);
    s.set_fill("t.met2", Fill::Dots);
    s.set_opacity("t.met2", 85);
    s.set_opacity("t.met1", 70);
    let p = s.project();
    assert_eq!(p.dense_dots.iter().copied().collect::<Vec<_>>(), vec![4]);
    assert_eq!(p.opacity.get(&4), Some(&85));
    assert!(!p.opacity.contains_key(&2), "the default is not stored");
    s.set_opacity("t.met2", 250);
    assert_eq!(s.item("t.met2").unwrap().opacity, 100);
}

#[test]
fn labels_follow_their_kinds_and_analyses_follow_their_rows() {
    let mut s = st();
    let p = s.project();
    assert!(!p.instance_names && p.macro_names);
    s.click_sub("pl.lbl", 0, Col::Visible);
    assert!(s.project().instance_names);
    s.click("pl.lbl", Col::Visible, M);
    let p = s.project();
    assert!(!p.instance_names && !p.macro_names);
    assert!(p.drc && p.fly && p.path && !p.cts, "analyses default");
}

#[test]
fn classes_are_set_by_name_and_unknown_names_are_refused() {
    let mut s = st();
    assert!(s.set_class("Power", false));
    assert!(!s.classes.power);
    assert!(!s.set_class("gold", true));
}

fn run(s: &mut LayerState, line: &str) -> Vec<String> {
    let c = parse_command(line).unwrap();
    s.run(&c, &sv()).0
}

#[test]
fn the_console_forms_of_the_mock_up_parse() {
    assert_eq!(
        parse_command(r#"layers.preset("met2/met3 nets")"#),
        Ok(Command::Preset("met2/met3 nets".into()))
    );
    assert_eq!(
        parse_command(r#"layers.set("met1", selectable=False)"#),
        Ok(Command::Set {
            layer: "met1".into(),
            visible: None,
            selectable: Some(false)
        })
    );
    assert_eq!(
        parse_command(r#"layers.set("met3", visible=True)"#),
        Ok(Command::Set {
            layer: "met3".into(),
            visible: Some(true),
            selectable: None
        })
    );
    assert_eq!(
        parse_command(r#"layers.set_class("power", visible=False)"#),
        Ok(Command::SetClass {
            class: "power".into(),
            visible: false
        })
    );
    assert_eq!(
        parse_command("layers.set('met1', visible=True, selectable=False)"),
        Ok(Command::Set {
            layer: "met1".into(),
            visible: Some(true),
            selectable: Some(false)
        })
    );
}

#[test]
fn console_errors_name_what_is_wrong() {
    let e = |l: &str| parse_command(l).unwrap_err();
    assert!(e(r#"layers.set("met1", colour=True)"#).contains("unknown argument colour"));
    assert!(e(r#"layers.set("met1")"#).contains("needs visible= or selectable="));
    assert!(e(r#"layers.set("met1", visible=Maybe)"#).contains("visible takes True or False"));
    assert!(e(r#"layers.set("met1", visible=True"#).contains("closing parenthesis"));
    assert!(e(r#"layers.preset("a", "b")"#).contains("one name"));
    assert!(e(r#"layers.set_class("power")"#).contains("needs visible="));
    assert!(e(r#"layers.frob("a")"#).contains("unknown command layers.frob"));
    assert!(e(r#"layers.set("met1, visible=True)"#).contains("not closed"));
    assert!(e("layers.set").contains("expected"));
    assert!(e(r#"layers.set_class("power", selectable=False)"#).contains("visible= only"));
    assert!(e(r#"layers.set("a", True)"#).contains("needs a name"));
    assert!(e(r#"layers.set("a",)"#).contains("missing after the comma"));
}

#[test]
fn console_commands_act_on_the_state() {
    let mut s = st();
    let out = run(&mut s, r#"layers.set("met3", visible=True)"#);
    assert_eq!(out, ["met3 set"]);
    assert!(v(&s, "t.met3"));
    run(&mut s, r#"layers.set("met1", selectable=False)"#);
    assert!(!s.item("t.met1").unwrap().s);
    run(&mut s, r#"layers.set_class("power", visible=False)"#);
    assert!(!s.classes.power);
    let (lines, came) = s.run(
        &parse_command(r#"layers.preset("Routing")"#).unwrap(),
        &sv(),
    );
    assert_eq!(lines, ["preset Routing"]);
    assert!(came.contains(&"t.met1".to_string()), "{came:?}");
    assert_eq!(s.preset.as_deref(), Some("Routing"));
}

#[test]
fn console_errors_for_unknown_layers_classes_and_presets_name_them() {
    let mut s = st();
    assert_eq!(
        run(&mut s, r#"layers.set("met9", visible=True)"#),
        ["no layer named met9"]
    );
    assert_eq!(
        run(&mut s, r#"layers.set_class("gold", visible=True)"#),
        ["no class named gold (signal, power, obstructions)"]
    );
    assert_eq!(run(&mut s, r#"layers.preset("x")"#), ["no preset named x"]);
    assert_eq!(
        run(&mut s, r#"layers.set("Labels", selectable=True)"#),
        ["Labels cannot be selected"]
    );
}

// ---- selectability in picking and snapping ----

/// A tile with one wire rectangle of each given technology layer, all over the same area, the
/// object of a wire naming its layer.
fn wire_tile(layers: &[u16]) -> sc_tiles::Tile {
    sc_tiles::Tile {
        id: sc_tiles::TileId { z: 0, x: 0, y: 0 },
        vectors: layers
            .iter()
            .map(|g| {
                let layer = sc_tiles::Layer::on(Kind::Wires, *g);
                (
                    layer,
                    vec![sc_tiles::Feature {
                        layer,
                        object: (6 << 56) | u64::from(*g),
                        rect: [0, 0, 100, 100],
                    }],
                )
            })
            .collect(),
        rasters: vec![],
        labels: vec![],
    }
}

/// What the canvas picks at `p`: the topmost layer first (a higher layer is drawn later), the
/// kinds that `Visibility::pickable` accepts.
fn picked(
    vis: &crate::tiles::Visibility,
    tiles: &[(u16, sc_tiles::Tile)],
    p: [f64; 2],
) -> Option<u64> {
    let mut order: Vec<&(u16, sc_tiles::Tile)> = tiles.iter().collect();
    order.sort_by_key(|(g, _)| std::cmp::Reverse(crate::tiles::group_rank(*g)));
    order.into_iter().find_map(|(g, t)| {
        crate::tiles::pick(t, p, 0.0, &|k| vis.pickable(*g, k)).map(|f| f.object & 0xffff)
    })
}

fn crossing() -> Vec<(u16, sc_tiles::Tile)> {
    vec![(2, wire_tile(&[2])), (4, wire_tile(&[4]))]
}

fn state_vis(s: &LayerState) -> crate::tiles::Visibility {
    s.project().visibility()
}

#[test]
fn a_layer_that_is_not_selectable_is_drawn_but_the_layer_under_it_is_picked() {
    let mut s = st();
    s.click("t.met1", Col::Visible, M);
    s.click("t.met2", Col::Visible, M);
    let tiles = crossing();
    let at = [50.0, 50.0];
    assert_eq!(
        picked(&state_vis(&s), &tiles, at),
        Some(4),
        "met2 is on top"
    );
    // met2 is drawn and ignored: the pick falls through to met1.
    s.click("t.met2", Col::Selectable, M);
    let v = state_vis(&s);
    assert!(v.shows(4, Kind::Wires), "still drawn");
    assert!(!v.pickable(4, Kind::Wires));
    assert_eq!(picked(&v, &tiles, at), Some(2));
    // Neither: nothing is picked.
    s.click("t.met1", Col::Selectable, M);
    assert_eq!(picked(&state_vis(&s), &tiles, at), None);
}

#[test]
fn a_hidden_layer_is_never_picked_even_when_its_selectable_setting_is_on() {
    let mut s = st();
    s.click("t.met1", Col::Visible, M);
    s.click("t.met2", Col::Visible, M);
    s.click("t.met2", Col::Visible, M); // hidden again, selectable still on
    assert!(s.item("t.met2").unwrap().s);
    assert_eq!(picked(&state_vis(&s), &crossing(), [50.0, 50.0]), Some(2));
}

#[test]
fn a_solo_picks_the_soloed_layer_only() {
    let mut s = st();
    s.click("t.met1", Col::Visible, M);
    s.click("t.met2", Col::Visible, M);
    s.click("t.met1", Col::Visible, ALT);
    assert_eq!(picked(&state_vis(&s), &crossing(), [50.0, 50.0]), Some(2));
    s.restore();
    assert_eq!(picked(&state_vis(&s), &crossing(), [50.0, 50.0]), Some(4));
}

#[test]
fn a_kind_of_a_layer_can_be_not_selectable_alone() {
    let mut s = st();
    s.click("t.met1", Col::Visible, M);
    let pin = |g: u16| {
        let layer = sc_tiles::Layer::on(Kind::Pins, g);
        sc_tiles::Tile {
            id: sc_tiles::TileId { z: 0, x: 0, y: 0 },
            vectors: vec![(
                layer,
                vec![sc_tiles::Feature {
                    layer,
                    object: (3 << 56) | 7,
                    rect: [0, 0, 100, 100],
                }],
            )],
            rasters: vec![],
            labels: vec![],
        }
    };
    let tiles = vec![(2u16, pin(2)), (2, wire_tile(&[2]))];
    assert_eq!(
        picked(&state_vis(&s), &tiles, [50.0, 50.0]),
        Some(7),
        "the pin is on top"
    );
    s.click_sub("t.met1", 0, Col::Selectable); // Pins
    let v = state_vis(&s);
    assert!(v.shows(2, Kind::Pins) && !v.pickable(2, Kind::Pins));
    assert_eq!(
        picked(&v, &tiles, [50.0, 50.0]),
        Some(2),
        "the wire under the pin"
    );
}

#[test]
fn placement_kinds_follow_their_selectable_column() {
    let mut s = st();
    let inst = crate::tiles::slot_of(Kind::Instances).unwrap();
    assert!(state_vis(&s).pickable(sc_tiles::PLACEMENT, Kind::Instances));
    s.click("pl.inst", Col::Selectable, M);
    let v = state_vis(&s);
    assert!(v.shows(sc_tiles::PLACEMENT, Kind::Instances), "still drawn");
    assert!(!v.pick_mask[inst] && !v.pickable(sc_tiles::PLACEMENT, Kind::Instances));
    assert!(v.pickable(sc_tiles::PLACEMENT, Kind::Rows));
    assert!(v.any_unpickable());
    assert!(!state_vis(&st()).any_unpickable());
}

#[test]
fn the_enclosures_of_a_via_follow_the_selectable_setting_of_the_via() {
    let mut s = st();
    s.click("t.via", Col::Visible, M);
    s.click_sub("t.via", 0, Col::Selectable); // Vias
    let v = state_vis(&s);
    for k in [
        Kind::Vias,
        Kind::ViaBelow,
        Kind::ViaAbove,
        Kind::SpecialVias,
    ] {
        assert!(v.shows(3, k), "{k:?} drawn");
        assert!(!v.pickable(3, k), "{k:?} ignored");
    }
}

#[test]
fn snapping_ignores_a_layer_that_is_not_selectable() {
    let mut s = st();
    s.click("t.met1", Col::Visible, M);
    let t = wire_tile(&[2]);
    let tiles = [(2u16, &t)];
    let near = [101.0, 101.0];
    assert!(crate::snap::snap(near, 5.0, &tiles, &state_vis(&s)).is_some());
    s.click("t.met1", Col::Selectable, M);
    assert!(crate::snap::snap(near, 5.0, &tiles, &state_vis(&s)).is_none());
}

#[test]
fn the_status_line_names_what_the_pointer_can_pick() {
    let mut s = st();
    s.apply_preset("Routing", &sv()).unwrap();
    s.click("t.met1", Col::Selectable, M);
    let picks = s.picks();
    assert!(picks.contains(&"met2".to_owned()) && !picks.contains(&"met1".to_owned()));
    assert!(
        !picks.contains(&"via".to_owned()),
        "cuts are not selectable in Routing"
    );
    assert!(picks.contains(&"markers".to_owned()), "{picks:?}");
    s.click("an.drc", Col::Visible, M);
    assert!(!s.picks().contains(&"markers".to_owned()));
}
