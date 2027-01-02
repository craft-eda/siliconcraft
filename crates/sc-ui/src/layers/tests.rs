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
            special: ["met1", "met4", "met5"].contains(name),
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
        place: vec![
            (Kind::Rows, Some(10)),
            (Kind::Instances, Some(20)),
            (Kind::Macros, Some(132)),
            (Kind::IoCells, Some(64)),
        ],
    }
}

/// The row of the I/O cells: after the macros, with its count from the manifest, on and
/// selectable like the other placement rows, in the presets where the macros are, and its kind
/// drawn and picked through the one slot of the kind.
#[test]
fn the_io_cells_row_is_in_the_placement_group_with_its_count_and_switches() {
    let mut s = st();
    let ids: Vec<&str> = s
        .group(GroupId::Placement)
        .items
        .iter()
        .map(|i| i.id.as_str())
        .collect();
    assert_eq!(
        ids,
        [
            "pl.rows",
            "pl.blk",
            "pl.mac",
            "pl.iocell",
            "pl.inst",
            "pl.io",
            "pl.pins",
            "pl.lbl"
        ]
    );
    let row = s.item("pl.iocell").unwrap();
    assert_eq!(row.name, "I/O cells");
    assert_eq!(row.count, Count::N(64));
    assert!(row.v && row.s);
    let slot = crate::tiles::slot_of(Kind::IoCells).unwrap();
    assert!(s.project().mask[slot] && s.project().pick_mask[slot]);
    // The eye hides the kind, the pick switch keeps it drawn and not selectable, and the other
    // rows do not follow.
    s.click("pl.iocell", Col::Selectable, M);
    let p = s.project();
    assert!(p.mask[slot] && !p.pick_mask[slot]);
    assert!(p.pick_mask[crate::tiles::slot_of(Kind::Macros).unwrap()]);
    s.click("pl.iocell", Col::Visible, M);
    let p = s.project();
    assert!(!p.mask[slot]);
    assert!(p.mask[crate::tiles::slot_of(Kind::Macros).unwrap()]);
    // The row is on in the presets that have the macros, and in no other.
    for (preset, on) in [
        ("All", true),
        ("Placement", true),
        ("Routing", true),
        ("Power grid", true),
        ("None", false),
    ] {
        s.apply_preset(preset, &sv()).unwrap();
        assert_eq!(v(&s, "pl.iocell"), on, "{preset}");
        assert_eq!(v(&s, "pl.iocell"), v(&s, "pl.mac"), "{preset}");
    }
}

/// A manifest without I/O cells gives the row a count of none, as the macros.
#[test]
fn the_io_cells_row_has_no_count_without_the_kind_in_the_manifest() {
    let mut inputs = sky130();
    inputs.place.retain(|(k, _)| *k != Kind::IoCells);
    let s = LayerState::new(&inputs);
    assert_eq!(s.item("pl.iocell").unwrap().count, Count::None);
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
    // The labels: instance names at the finest level are on as before, macro names show the
    // number of macros.
    let lbl = s.item("pl.lbl").unwrap();
    assert_eq!(lbl.subs[0].name, "Instance names");
    assert!(lbl.subs[0].v && lbl.subs[1].v);
    assert_eq!(lbl.subs[0].count, Count::Text("finest level".into()));
    assert_eq!(lbl.subs[1].count, Count::N(132));
    assert!(p.instance_names && p.macro_names);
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
    let mut s = st();
    assert_eq!(s.tri(GroupId::Placement, Col::Selectable), Tri::On);
    assert_eq!(s.tri(GroupId::Analysis, Col::Selectable), Tri::On);
    // Switching every pickable row off gives Off, not Mixed: Labels and Fly-lines have a stored
    // selectable value that no click can change, and they do not count.
    s.click_group(GroupId::Placement, Col::Selectable);
    s.click_group(GroupId::Analysis, Col::Selectable);
    assert_eq!(s.tri(GroupId::Placement, Col::Selectable), Tri::Off);
    assert_eq!(s.tri(GroupId::Analysis, Col::Selectable), Tri::Off);
    assert!(s.item("pl.lbl").unwrap().s && s.item("an.fly").unwrap().s);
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
fn number_keys_follow_the_metal_stack_and_toggle_the_metal_only() {
    let mut s = st();
    assert_eq!(s.key_count(), 6);
    assert!(s.key(2, false)); // met1 only: the via above it is not touched
    assert!(v(&s, "t.met1") && !v(&s, "t.via") && !v(&s, "t.mcon"));
    s.click("t.via", Col::Visible, M);
    assert!(s.key(2, false));
    assert!(
        !v(&s, "t.met1") && v(&s, "t.via"),
        "the cut keeps its own state"
    );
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
    assert_eq!(s.order().len(), 8);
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
    assert_eq!(s.order().len(), 8 + 11 + 5);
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
fn highlight_ranges_are_the_matched_characters_merged() {
    let t = filter::Terms::new("me, met");
    assert_eq!(t.ranges("met1 met2"), vec![(0, 3)]);
    let t = filter::Terms::new("mt1");
    assert_eq!(t.ranges("metal1"), vec![(0, 1), (2, 3), (5, 6)]);
}

/// F1: the Layers filter is the one fuzzy matcher of names: `mt1` finds `metal1` and `met1`; a
/// group title opens its whole group only when the matched characters are one run (`place`, `ment`
/// on Placement), a scattered match (`met` on Placement) shows only the rows that match themselves.
#[test]
fn the_layers_filter_is_the_shared_fuzzy_matcher() {
    assert!(filter::Terms::new("mt1").hit("metal1"));
    let mut s = st();
    s.q = "mt1".into();
    assert!(s.order().contains(&"t.met1".to_string()), "{:?}", s.order());
    s.q = "met".into();
    assert!(
        !s.order().iter().any(|id| id.starts_with("pl.")),
        "met is scattered on Placement: {:?}",
        s.order()
    );
    for q in ["place", "ment", "Placement"] {
        s.q = q.into();
        let pl = s.order().iter().filter(|id| id.starts_with("pl.")).count();
        assert_eq!(pl, 8, "{q}: the whole group");
    }
}

/// F1: the Layers filter and the trigram index of the hierarchy hold no matcher of their own: the
/// only matching is `craft_core::fuzzy` (and, for a hierarchy glob, `craft_core::names::glob`, called by
/// the hierarchy index).
#[test]
fn the_filters_hold_no_matcher_of_their_own() {
    // The code before the test module (a test counter of the file stays in).
    let code = |src: &str| {
        src.split("\nmod tests")
            .next()
            .unwrap_or_default()
            .to_owned()
    };
    let layers = code(include_str!("filter.rs"));
    let trigram = code(include_str!("../../../sc-cmd-view/src/hier/trigram.rs"));
    for (file, src) in [("layers/filter.rs", &layers), ("hier/trigram.rs", &trigram)] {
        for own in [
            ".contains(",
            ".find(",
            "glob(",
            "nucleo",
            "starts_with(",
            "ends_with(",
            "to_lowercase",
            "eq_ignore_ascii_case",
            "char_indices",
            "Regex",
            "strip_prefix(",
            "strip_suffix(",
            ".matches(",
        ] {
            assert!(!src.contains(own), "{file} matches with {own} on its own");
        }
    }
    assert!(
        layers.contains("Fuzzy::new"),
        "the Layers filter calls the shared matcher"
    );
}

/// I2: the matchers of the filter are made once per filter text, not per term and name on every
/// frame: the rows, the count of the matches, the marks of every name and a second frame with the
/// same text make no new matcher; a new text makes one per term.
#[test]
fn the_filter_makes_its_matchers_once_per_text() {
    let made = || filter::MADE.with(std::cell::Cell::get);
    let mut s = st();
    s.q = "met, via".into();
    let before = made();
    for _frame in 0..3 {
        assert!(s.shown().iter().any(|r| r.name_match));
        assert!(s.matching().contains(&"t.met1".to_owned()));
        let t = s.terms();
        for g in &s.groups {
            for i in &g.items {
                let _ = t.ranges(&i.name);
            }
        }
    }
    assert_eq!(made() - before, 2, "one matcher per term, once");
    s.q = "mt1".into();
    let _ = s.shown();
    let _ = s.shown();
    assert_eq!(made() - before, 3, "a new text makes its own");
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
    // The metals of the grid of this design and the cuts its straps end on, not the ones the via
    // stacks pass through.
    assert_eq!(on, ["met1", "via3", "met4", "via4", "met5"]);
    assert!(v(&s, "pl.rows") && v(&s, "pl.mac") && !v(&s, "pl.inst"));
    assert!(s.classes.power && !s.classes.signal);
    s.apply_preset("Placement", &sv()).unwrap();
    assert!(v(&s, "pl.inst") && !v(&s, "t.met1"));
}

/// The Power grid preset follows the design, not the names or the number of its layers: a stack of
/// fourteen metals, more than there are number keys, with a grid on the lowest and the top three.
#[test]
fn the_power_grid_preset_shows_the_metals_that_have_special_wiring() {
    let tech = |grid: &[usize]| -> Vec<TechIn> {
        (0..27)
            .map(|g| {
                let (metal, cut) = (g / 2 + 1, g % 2 == 1);
                TechIn {
                    group: g as u16,
                    name: format!("{}{metal}", if cut { "c" } else { "w" }),
                    cut,
                    horizontal: (!cut).then_some(metal % 2 == 0),
                    tier: 1,
                    key: (!cut && metal <= 10).then_some(metal as u8),
                    below: None,
                    special: !cut && grid.contains(&metal),
                    kinds: Vec::new(),
                    bytes: None,
                }
            })
            .collect()
    };
    let on = |grid: &[usize]| -> Vec<String> {
        let mut s = LayerState::new(&Inputs {
            tech: tech(grid),
            place: Vec::new(),
        });
        s.apply_preset("Power grid", &sv()).unwrap();
        let items = &s.group(GroupId::Technology).items;
        items
            .iter()
            .filter(|i| i.v)
            .map(|i| i.name.clone())
            .collect()
    };
    assert_eq!(
        on(&[1, 12, 13, 14]),
        ["w1", "c11", "w12", "c12", "w13", "c13", "w14"]
    );
    // A design without a power grid has nothing to show.
    assert_eq!(on(&[]), Vec::<String>::new());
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
    assert!(
        p.instance_names && p.macro_names,
        "both name kinds start on"
    );
    s.click_sub("pl.lbl", 0, Col::Visible);
    assert!(!s.project().instance_names && s.project().macro_names);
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
    assert_eq!(out, Vec::<String>::new());
    assert!(v(&s, "t.met3"));
    run(&mut s, r#"layers.set("met1", selectable=False)"#);
    assert!(!s.item("t.met1").unwrap().s);
    run(&mut s, r#"layers.set_class("power", visible=False)"#);
    assert!(!s.classes.power);
    let (lines, came) = s.run(
        &parse_command(r#"layers.preset("Routing")"#).unwrap(),
        &sv(),
    );
    assert_eq!(lines, Vec::<String>::new());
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
    let tiles = [(2u16, &t, &[][..])];
    let near = [101.0, 101.0];
    assert!(crate::snap::snap(near, 5.0, &tiles, &state_vis(&s)).is_some());
    s.click("t.met1", Col::Selectable, M);
    assert!(crate::snap::snap(near, 5.0, &tiles, &state_vis(&s)).is_none());
}

#[test]
fn the_status_line_names_what_the_pointer_can_pick() {
    // Nothing has run: no markers and no path in the list, every name in lower case.
    let d = st();
    let picks = d.picks();
    assert!(!picks.contains(&"markers".to_owned()) && !picks.iter().any(|p| p.contains("path")));
    assert!(picks.contains(&"i/o pins".to_owned()), "{picks:?}");
    assert!(picks.iter().all(|p| *p == p.to_lowercase()), "{picks:?}");
    let mut s = st();
    s.sync_analyses(&Analyses {
        drc_run: Run::Done,
        drc: Some((5, Some(1), vec![("short".into(), "Short".into(), 5)])),
        path: true,
        ..Analyses::default()
    });
    assert!(s.picks().contains(&"timing path".to_owned()));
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

// ---- the real stacks and the layout of the panel ----

const IBEX: &str = include_str!("testdata/ibex-meta.json");
const CVA6: &str = include_str!("testdata/cva6-meta.json");

fn real(json: &str) -> (crate::tiles::ClientMeta, Inputs) {
    let meta = sc_tiles::route::parse_meta(json).expect("the meta of a served design");
    let inputs = Inputs::from_meta(&meta);
    (meta, inputs)
}

#[test]
fn the_stack_of_a_real_design_gives_the_rows_keys_tiers_counts_and_sizes() {
    for (json, name) in [(IBEX, "ibex"), (CVA6, "cva6")] {
        let (meta, inputs) = real(json);
        let names: Vec<&str> = inputs.tech.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "li1", "mcon", "met1", "via", "met2", "via2", "met3", "via3", "met4", "via4",
                "met5"
            ],
            "{name}: the layers with tiles, in library order, none for the wells"
        );
        let keys: Vec<Option<u8>> = inputs.tech.iter().map(|t| t.key).collect();
        assert_eq!(
            keys,
            [
                Some(1),
                None,
                Some(2),
                None,
                Some(3),
                None,
                Some(4),
                None,
                Some(5),
                None,
                Some(6)
            ]
        );
        let tiers: Vec<u8> = inputs
            .tech
            .iter()
            .filter(|t| !t.cut)
            .map(|t| t.tier)
            .collect();
        assert_eq!(
            tiers,
            [0, 0, 1, 1, 2, 2],
            "heavier lines higher in the stack"
        );
        let dirs: Vec<Option<bool>> = inputs
            .tech
            .iter()
            .filter(|t| !t.cut)
            .map(|t| t.horizontal)
            .collect();
        assert_eq!(
            dirs,
            [
                Some(false),
                Some(true),
                Some(false),
                Some(true),
                Some(false),
                Some(true)
            ],
            "li1 is vertical (backward hatch), met1 horizontal"
        );
        // A cut takes the metal below: via (3) joins met1 (2).
        let via = inputs.tech.iter().find(|t| t.name == "via").unwrap();
        assert_eq!(via.below, Some(4), "{name}");
        // Counts and sizes come from the manifest.
        let li1 = inputs.tech.iter().find(|t| t.name == "li1").unwrap();
        let pins = li1.kinds.iter().find(|k| k.0 == Kind::Pins).unwrap().1;
        assert_eq!(pins, meta.kind_count(2, Kind::Pins));
        assert!(pins.unwrap() > 1000, "{name} li1 pins {pins:?}");
        assert!(li1.bytes.unwrap() > 100_000);
        // A metal always lists Pins, Wires, Obstructions and a cut Vias, Obstructions, each with
        // its count, 0 included (the li1 of a routed design has no wires of its own).
        for t in &inputs.tech {
            let kinds: Vec<Kind> = t.kinds.iter().map(|k| k.0).collect();
            let want: &[Kind] = if t.cut {
                &[Kind::Vias, Kind::Obstructions]
            } else {
                &[Kind::Pins, Kind::Wires, Kind::Obstructions]
            };
            assert_eq!(kinds, want, "{name} {}", t.name);
            assert!(
                t.kinds.iter().all(|k| k.1.is_some()),
                "{name} {}: counts",
                t.name
            );
        }
        let wires = li1.kinds.iter().find(|k| k.0 == Kind::Wires).unwrap().1;
        assert_eq!(wires, meta.kind_count(2, Kind::Wires));
        assert!(
            inputs
                .tech
                .iter()
                .flat_map(|t| &t.kinds)
                .any(|k| k.1 == Some(0)),
            "{name}: a kind without shapes is listed with 0"
        );
        let rows = inputs.place.iter().find(|p| p.0 == Kind::Rows).unwrap().1;
        assert_eq!(rows, meta.kind_total(Kind::Rows));
        assert!(rows.unwrap() > 100);
    }
}

/// The texts of one frame of the panel at `w` by `h` points, with their boxes.
fn panel_texts(
    c: &mut crate::model::Connected,
    presets: &mut SavedPresets,
    w: f32,
    h: f32,
) -> Vec<(String, egui::Rect)> {
    fn walk(s: &egui::Shape, out: &mut Vec<(String, egui::Rect)>) {
        match s {
            // An icon that the test context has not loaded draws a warning sign: not a text.
            egui::Shape::Text(t) if t.galley.job.text.starts_with('\u{26a0}') => {}
            egui::Shape::Text(t) => out.push((
                t.galley.job.text.clone(),
                t.galley.rect.translate(t.pos.to_vec2()),
            )),
            egui::Shape::Vec(v) => v.iter().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    let ctx = egui::Context::default();
    let mut texts = Vec::new();
    for _ in 0..3 {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(w, h),
            )),
            ..egui::RawInput::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            view::panel(ui, c, presets);
        });
        out.textures_delta.clear();
        texts.clear();
        for s in &out.shapes {
            walk(&s.shape, &mut texts);
        }
    }
    texts
}

fn assert_inside_and_apart(texts: &[(String, egui::Rect)], w: f32, h: f32, at: &str) {
    let area = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(w, h));
    for (t, r) in texts {
        assert!(
            area.expand(0.5).contains_rect(*r),
            "`{t}` {r:?} is outside the panel {at}; near: {:?}",
            texts
                .iter()
                .filter(|x| (x.1.center().y - r.center().y).abs() < 30.0)
                .map(|x| (x.0.clone(), x.1))
                .collect::<Vec<_>>()
        );
    }
    for (i, (a, ra)) in texts.iter().enumerate() {
        for (b, rb) in &texts[i + 1..] {
            // The letter A of the labels swatch is drawn twice, half a point apart (its weight).
            if a == b && (ra.min.x - rb.min.x).abs() < 1.0 {
                continue;
            }
            let hit = ra.intersect(*rb);
            assert!(
                hit.width() <= 1.0 || hit.height() <= 1.0,
                "`{a}` {ra:?} and `{b}` {rb:?} overlap {at}"
            );
        }
    }
}

fn find<'a>(texts: &'a [(String, egui::Rect)], want: &str) -> Option<&'a egui::Rect> {
    texts.iter().find(|t| t.0 == want).map(|t| &t.1)
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one frame per width and stack, with every part checked"
)]
fn the_panel_lays_out_every_part_at_dock_width_and_wide_on_the_real_stacks() {
    let check: crate::drc::wire::CheckOut =
        serde_json::from_str(include_str!("../drc/testdata/ibex-check.json")).unwrap();
    let (mut c, _dir, _running) = crate::timing::tests::connected();
    let mut presets = SavedPresets::default();
    presets.save(st().to_saved("met2/met3 nets")).unwrap();
    for json in [IBEX, CVA6] {
        let (_, inputs) = real(json);
        for (w, h, wide) in [(340.0, 900.0, false), (600.0, 900.0, true)] {
            c.layers = LayerState::new(&inputs);
            c.drc.check = Some((1, check.clone()));
            c.layers
                .apply_preset("Routing", &SavedPresets::default())
                .unwrap();
            c.layers.item_mut("t.met2").unwrap().open = true;
            let texts = panel_texts(&mut c, &mut presets, w, h);
            let at = format!("at {w} x {h}");
            assert_inside_and_apart(&texts, w, h, &at);
            let mut want: Vec<String> = [
                "Layer",
                "Placement",
                "Technology",
                "Analysis overlays",
                "Hierarchy colours",
                "Signal",
                "Power",
                "Obstructions",
                "Rows",
                "Blockages",
                "Macros",
                "I/O cells",
                "Instances",
                "I/O pins",
                "Pins",
                "Labels",
                "li1",
                "mcon",
                "met1",
                "via",
                "met2",
                "via2",
                "met3",
                "via3",
                "met4",
                "via4",
                "met5",
                "DRC markers",
                "Timing path",
                "Clock tree",
                "Fly-lines",
                "All",
                "None",
                "Routing",
                "Power grid",
                "Saved",
                "met2/met3 nets",
                "Save",
                "Show all",
                "Hide all",
                "Colour a module in the Hierarchy tab and it is listed here.",
            ]
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
            // The Placement preset is a chip too.
            want.push("Placement".into());
            for t in &want {
                assert!(find(&texts, t).is_some(), "`{t}` is not drawn {at}");
            }
            // The metals have their number key and a count; "not run" stands for the analyses.
            for k in ["1", "2", "3", "4", "5", "6"] {
                assert!(find(&texts, k).is_some(), "key {k} {at}");
            }
            assert!(find(&texts, "not run").is_some(), "{at}");
            // The group counts: Placement 4 of 8 on in Routing, Technology 11 of 11.
            assert!(find(&texts, "11 of 11").is_some(), "{at}");
            assert!(find(&texts, "4 of 8").is_some(), "{at}");
            if wide {
                for t in ["Fill", "Opacity", "Key", "Shapes", "Tiles"] {
                    assert!(find(&texts, t).is_some(), "column {t} {at}");
                }
                assert!(
                    texts
                        .iter()
                        .any(|t| t.0.ends_with(" MB") || t.0.ends_with(" kB")),
                    "the download size of an uncached layer {at}"
                );
                assert!(
                    find(&texts, "Hatch /").is_none(),
                    "no expansion needed {at}"
                );
                assert!(texts.iter().any(|t| t.0 == "70%"), "opacity inline {at}");
            } else {
                let met2 = c.layers.item("t.met2").unwrap();
                let mut want: Vec<String> = met2.subs.iter().map(|k| k.name.clone()).collect();
                assert!(!want.is_empty(), "met2 has kinds with content");
                want.extend(["Fill", "Opacity", "Hatch \\", "Dense dots", "70%"].map(String::from));
                for t in &want {
                    assert!(
                        find(&texts, t).is_some(),
                        "expanded met2: `{t}` {at}: {:?}",
                        texts.iter().map(|x| x.0.as_str()).collect::<Vec<_>>()
                    );
                }
                assert!(
                    find(&texts, "Alt-click solo · Shift-click range").is_some(),
                    "footer {at}"
                );
                assert!(find(&texts, "1").is_some() && find(&texts, "metals").is_some());
                assert!(
                    find(&texts, "Placement tiles only · nothing to download").is_some()
                        || texts.iter().any(|t| t.0.contains("cached")),
                    "the tile summary {at}"
                );
            }
            // Every row of the stack has a count in the data font.
            assert!(
                texts
                    .iter()
                    .filter(|t| t.0.ends_with(" k") || t.0.ends_with(" M"))
                    .count()
                    >= 4,
                "counts {at}"
            );
        }
    }
}

#[test]
fn the_filter_and_the_solo_banner_lay_out_at_dock_width() {
    let (mut c, _dir, _running) = crate::timing::tests::connected();
    let mut presets = SavedPresets::default();
    let (_, inputs) = real(CVA6);
    c.layers = LayerState::new(&inputs);
    c.layers.q = "met".into();
    c.layers.click("t.met3", Col::Visible, ALT);
    let texts = panel_texts(&mut c, &mut presets, 340.0, 900.0);
    assert_inside_and_apart(&texts, 340.0, 900.0, "filtered and solo at 340");
    assert!(find(&texts, "5 of 24 match").is_some(), "{texts:?}");
    assert!(find(&texts, "Show 5").is_some() && find(&texts, "Hide 5").is_some());
    assert!(find(&texts, "Solo ").is_some() && find(&texts, "met3").is_some());
    assert!(find(&texts, "Esc or Alt-click to restore").is_some());
    assert!(find(&texts, "Restore").is_some());
    assert!(find(&texts, "mcon").is_none(), "only the matching rows");
}

#[test]
fn the_selection_slot_always_carries_the_picks() {
    let picks = ["met2".to_owned(), "markers".to_owned()];
    assert_eq!(view::selection_slot("", &picks), "Picks: met2, markers");
    assert_eq!(
        view::selection_slot("Wire n5", &picks),
        "Wire n5 · Picks: met2, markers"
    );
    assert_eq!(view::selection_slot("Wire n5", &[]), "Wire n5");
    assert_eq!(view::selection_slot("", &[]), "");
}

#[test]
fn the_selectable_column_of_markers_their_rules_and_the_path_reaches_their_picks() {
    let mut s = st();
    s.sync_analyses(&Analyses {
        drc_run: Run::Done,
        drc: Some((
            5,
            Some(3),
            vec![
                ("short".into(), "Short".into(), 3),
                ("metal_spacing".into(), "Metal spacing".into(), 2),
            ],
        )),
        path: true,
        ..Analyses::default()
    });
    let p = s.project();
    assert!(p.marker_pickable("short") && p.marker_pickable("metal_spacing") && p.path_pickable());
    // One rule not selectable: its markers are ignored, the other rule's are not.
    s.click_sub("an.drc", 0, Col::Selectable);
    let p = s.project();
    assert!(p.drc, "still drawn");
    assert!(!p.marker_pickable("short") && p.marker_pickable("metal_spacing"));
    // The whole row not selectable.
    s.click("an.drc", Col::Selectable, M);
    assert!(!s.project().marker_pickable("metal_spacing"));
    s.click("an.drc", Col::Selectable, M);
    // Hidden: never picked, whatever the column says.
    s.click("an.drc", Col::Visible, M);
    assert!(s.item("an.drc").unwrap().s && !s.project().marker_pickable("metal_spacing"));
    // The path.
    s.click("an.path", Col::Selectable, M);
    assert!(s.project().path && !s.project().path_pickable());
    s.click("an.path", Col::Selectable, M);
    s.click("an.path", Col::Visible, M);
    assert!(!s.project().path_pickable(), "hidden is never selectable");
}

fn pins_of(s: &LayerState) -> Vec<(String, bool, bool)> {
    s.group(GroupId::Technology)
        .items
        .iter()
        .flat_map(|i| i.subs.iter().filter(|k| k.kind == Some(Kind::Pins)))
        .map(|k| (k.name.clone(), k.v, k.s))
        .collect()
}

#[test]
fn placement_pins_is_a_class_switch_over_the_pins_kind_of_every_layer() {
    let mut s = st();
    let row = |s: &LayerState| s.item("pl.pins").unwrap().clone();
    assert_eq!(
        pins_of(&s).len(),
        6,
        "one Pins kind on each of the six metals"
    );
    let r = row(&s);
    assert!(r.v && r.s && !r.v_mixed && !r.s_mixed);
    assert_eq!(r.count, Count::N(30), "the sum of the counts of the kinds");
    // The row off turns every layer's Pins off.
    s.click("pl.pins", Col::Visible, M);
    assert!(pins_of(&s).iter().all(|k| !k.1), "{:?}", pins_of(&s));
    let r = row(&s);
    assert!(!r.v && !r.v_mixed);
    s.click("t.met2", Col::Visible, M);
    assert!(!state_vis(&s).shows(4, Kind::Pins));
    // One layer's Pins on shows the row as mixed.
    s.click_sub("t.met2", 0, Col::Visible);
    let r = row(&s);
    assert!(r.v && r.v_mixed, "mixed: {r:?}");
    assert!(state_vis(&s).shows(4, Kind::Pins) && !state_vis(&s).shows(2, Kind::Pins));
    // A click on a mixed row turns every kind on.
    s.click("pl.pins", Col::Visible, M);
    assert!(pins_of(&s).iter().all(|k| k.1));
    assert!(!row(&s).v_mixed);
    // The same for the selectable column.
    s.click("pl.pins", Col::Selectable, M);
    assert!(pins_of(&s).iter().all(|k| !k.2));
    s.click_sub("t.met1", 0, Col::Selectable);
    let r = row(&s);
    assert!(r.s && r.s_mixed, "{r:?}");
    s.click("pl.pins", Col::Selectable, M);
    assert!(pins_of(&s).iter().all(|k| k.2));
}

#[test]
fn a_pin_of_a_layer_is_decided_by_the_pins_kind_of_that_layer_only() {
    let mut s = st();
    s.apply_preset("Routing", &sv()).unwrap();
    // Routing: the class is visible and not selectable on every layer.
    assert!(pins_of(&s).iter().all(|k| k.1 && !k.2), "{:?}", pins_of(&s));
    let v = state_vis(&s);
    assert!(v.shows(4, Kind::Pins) && !v.pickable(4, Kind::Pins));
    // One layer's own kind makes its pins pickable and the row mixed.
    s.click_sub("t.met2", 0, Col::Selectable);
    let v = state_vis(&s);
    assert!(v.pickable(4, Kind::Pins) && !v.pickable(2, Kind::Pins));
    assert!(s.item("pl.pins").unwrap().s_mixed);
    // Presets set the class on every layer.
    s.apply_preset("Power grid", &sv()).unwrap();
    assert!(pins_of(&s).iter().all(|k| !k.1), "Power grid hides pins");
    s.apply_preset("All", &sv()).unwrap();
    assert!(pins_of(&s).iter().all(|k| k.1 && k.2));
}

#[test]
fn a_saved_preset_restores_the_pins_kind_of_each_layer() {
    let mut s = st();
    s.click_sub("t.met3", 0, Col::Visible);
    s.click_sub("t.met5", 0, Col::Selectable);
    let want = pins_of(&s);
    let mut saved = SavedPresets::default();
    saved.save(s.to_saved("mixed pins")).unwrap();
    let mut t = st();
    t.apply_preset("None", &sv()).unwrap();
    assert!(pins_of(&t).iter().all(|k| !k.1));
    t.apply_preset("mixed pins", &saved).unwrap();
    assert_eq!(pins_of(&t), want);
    assert!(t.item("pl.pins").unwrap().v_mixed && t.item("pl.pins").unwrap().s_mixed);
}

#[test]
fn no_preset_is_marked_during_a_solo_and_restore_brings_the_mark_back() {
    let mut s = st();
    assert_eq!(s.active_preset(), Some("Placement"));
    s.click("t.met3", Col::Visible, ALT);
    assert_eq!(s.active_preset(), None);
    s.restore();
    assert_eq!(s.active_preset(), Some("Placement"));
}

#[test]
fn an_analysis_row_says_not_run_only_when_the_analysis_has_not_run() {
    let mut s = st();
    let trees = Some((
        vec![(0u32, "clk_i".to_owned()), (1, "clk_b".to_owned())],
        0u32,
    ));
    let count = |s: &LayerState| s.item("an.cts").unwrap().count.clone();
    s.sync_analyses(&Analyses::default());
    assert_eq!(count(&s), Count::NotRun);
    // The chip says ready but the trees are not here yet: no text and no "not run".
    s.sync_analyses(&Analyses {
        cts_run: Run::Done,
        ..Analyses::default()
    });
    assert_eq!(count(&s), Count::None);
    s.sync_analyses(&Analyses {
        cts_run: Run::Done,
        trees: trees.clone(),
        ..Analyses::default()
    });
    assert_eq!(count(&s), Count::N(2));
    let subs: Vec<(String, bool)> = s
        .item("an.cts")
        .unwrap()
        .subs
        .iter()
        .map(|x| (x.name.clone(), x.v))
        .collect();
    assert_eq!(
        subs,
        [
            ("clk_i".into(), true),
            ("clk_b".into(), false),
            ("Sinks".into(), true)
        ]
    );
    s.sync_analyses(&Analyses {
        cts_run: Run::Running,
        trees,
        ..Analyses::default()
    });
    assert_eq!(count(&s), Count::Text("running".into()));
    // The rule check.
    s.sync_analyses(&Analyses {
        drc_run: Run::Done,
        ..Analyses::default()
    });
    assert_eq!(s.item("an.drc").unwrap().count, Count::None);
    s.sync_analyses(&Analyses {
        drc_run: Run::Failed,
        ..Analyses::default()
    });
    assert_eq!(
        s.item("an.drc").unwrap().count,
        Count::Text("failed".into())
    );
    assert_eq!(
        s.item("an.path").unwrap().count,
        Count::Text("no path".into())
    );
}
