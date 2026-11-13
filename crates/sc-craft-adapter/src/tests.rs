use crate::docking::{Panel, Workspace};
use crate::menu::{self, Action};
use crate::theme::{self, Brightness};
use craft_menu::CommandRef;
use craft_ui::docking::{DockArea, Hit};
use craft_ui::docking::{Node, Side};
use craft_ui::layout::SplitSize;

#[test]
fn closing_and_reopening_a_panel_restores_one_instance() {
    let mut workspace = Workspace::default();
    workspace.set_visible(Panel::Hierarchy, false).unwrap();
    assert!(!workspace.layout().contains(&Panel::Hierarchy));
    workspace.set_visible(Panel::Hierarchy, true).unwrap();
    workspace.set_visible(Panel::Hierarchy, true).unwrap();
    assert_eq!(
        workspace
            .layout()
            .panels()
            .iter()
            .filter(|p| ***p == Panel::Hierarchy)
            .count(),
        1
    );
}

#[test]
fn save_restore_and_reset_keep_the_canvas_and_panel_locations() {
    let mut workspace = Workspace::default();
    workspace.set_visible(Panel::Metrics, false).unwrap();
    let saved = workspace.to_json().unwrap();
    let mut loaded = Workspace::from_json(&saved).unwrap();
    assert_eq!(loaded.to_json().unwrap(), saved);
    assert!(!loaded.layout().contains(&Panel::Metrics));
    loaded.reset();
    assert!(loaded.layout().contains(&Panel::Canvas));
    assert!(loaded.layout().contains(&Panel::Metrics));
}

#[test]
fn malformed_and_unknown_layouts_are_rejected() {
    assert!(Workspace::from_json("{").unwrap_err().contains("JSON"));
    let saved = Workspace::default().to_json().unwrap();
    let unknown = saved.replacen("\"Canvas\"", "\"UnknownPanel\"", 1);
    assert!(
        Workspace::from_json(&unknown)
            .unwrap_err()
            .contains("unknown variant")
    );
    let mut missing_canvas: serde_json::Value = serde_json::from_str(&saved).unwrap();
    missing_canvas["layout"]["root"] = serde_json::Value::Null;
    assert!(
        Workspace::from_json(&missing_canvas.to_string())
            .unwrap_err()
            .contains("canvas")
    );
}

#[test]
fn unknown_and_missing_workspace_fields_are_rejected() {
    let saved = Workspace::default().to_json().unwrap();
    let mut value: serde_json::Value = serde_json::from_str(&saved).unwrap();
    value["extra"] = serde_json::json!(true);
    assert!(
        Workspace::from_json(&value.to_string())
            .unwrap_err()
            .contains("unknown workspace field `extra`")
    );
    value.as_object_mut().unwrap().remove("extra");
    value["layout"]["extra"] = serde_json::json!(true);
    assert!(
        Workspace::from_json(&value.to_string())
            .unwrap_err()
            .contains("unknown layout field `extra`")
    );
    value["layout"].as_object_mut().unwrap().remove("extra");
    value.as_object_mut().unwrap().remove("version");
    assert!(
        Workspace::from_json(&value.to_string())
            .unwrap_err()
            .contains("missing workspace field `version`")
    );
}

#[test]
fn protected_canvas_cannot_close() {
    let mut workspace = Workspace::default();
    assert!(workspace.set_visible(Panel::Canvas, false).is_err());
    assert!(workspace.layout().contains(&Panel::Canvas));
}

#[test]
fn brightness_has_four_distinct_palettes_and_charcoal_default() {
    assert_eq!(Brightness::default(), Brightness::MediumDark);
    let colors: Vec<_> = Brightness::ALL
        .map(|brightness| theme::tokens(brightness).panel)
        .into();
    assert_eq!(colors.len(), 4);
    for index in 0..colors.len() {
        assert!(!colors[index + 1..].contains(&colors[index]));
    }
    assert!(theme::tokens(Brightness::Dark).dark);
    assert!(!theme::tokens(Brightness::Light).dark);
}

#[test]
fn report_panels_have_stable_default_locations() {
    let workspace = Workspace::default();
    for panel in [
        Panel::TimingPaths,
        Panel::SlackHistogram,
        Panel::PathInspector,
    ] {
        assert!(workspace.layout().contains(&panel), "{}", panel.id());
    }
    assert_eq!(Panel::TimingPaths.label(), "Timing Paths");
    assert_eq!(Panel::PathInspector.id(), "pathInspector");
    let Some(Node::Split {
        size: SplitSize::FixedFirst(left_width),
        first: left,
        second: rest,
        ..
    }) = &workspace.layout().root
    else {
        panic!("the hierarchy dock must reserve its width at the left");
    };
    assert_eq!(*left_width, crate::docking::HIERARCHY_WIDTH);
    assert_eq!(*left_width, 400.0);
    let Node::Dock {
        side: Side::Start,
        columns: left_columns,
    } = left.as_ref()
    else {
        panic!("the left pane must be a Craft dock at the start side");
    };
    assert_eq!(left_columns.len(), 1);
    assert!(
        !left_columns[0].iconic,
        "the hierarchy dock is not an icon rail"
    );
    assert_eq!(left_columns[0].width, 400.0);
    assert_eq!(left_columns[0].groups.len(), 1);
    assert_eq!(left_columns[0].groups[0].panels, vec![Panel::Hierarchy]);
    let Node::Split {
        size: SplitSize::FixedSecond(338.0),
        first,
        second,
        ..
    } = rest.as_ref()
    else {
        panic!("the right dock must reserve its source width");
    };
    let Node::Split {
        size: SplitSize::FixedSecond(282.0),
        second: bottom,
        ..
    } = first.as_ref()
    else {
        panic!("the bottom report deck must reserve 282 points");
    };
    let Node::Tabs { panels, active: 0 } = bottom.as_ref() else {
        panic!("the report deck must be tabbed and active");
    };
    assert_eq!(panels.first(), Some(&Panel::TimingPaths));
    let Node::Dock { columns, .. } = second.as_ref() else {
        panic!("right pane must be a Craft dock");
    };
    assert_eq!(columns.len(), 1, "Hierarchy moved to the left dock");
    assert!(!columns[0].iconic);
    assert_eq!(columns[0].width, 300.0);
    assert_eq!(columns[0].groups.len(), 1);
    assert_eq!(
        columns[0].groups[0].panels,
        vec![Panel::Properties, Panel::Layers, Panel::PathInspector]
    );
    assert_eq!(columns[0].groups[0].active, 1);
}

#[test]
fn report_tabs_remain_visible_beside_craft_header_controls() {
    struct Empty;
    impl crate::docking::PanelContent<Panel> for Empty {
        fn body(&mut self, _ui: &mut egui::Ui, _panel: &Panel) {}
    }
    let ctx = egui::Context::default();
    theme::install_fonts(&ctx);
    crate::icons::install(&ctx);
    theme::apply(&ctx, Brightness::MediumDark);
    let workspace = Workspace::default();
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1_446.0, 760.0),
        )),
        ..Default::default()
    };
    for _ in 0..2 {
        let mut actions = Vec::new();
        let mut output = ctx.run_ui(input.clone(), |ui| {
            actions = crate::docking::show_with(
                ui,
                &workspace,
                &mut Empty,
                Brightness::MediumDark,
                crate::docking::DockView::default(),
            )
            .actions;
        });
        output.textures_delta.clear();
        assert!(actions.is_empty(), "unexpected dock actions: {actions:?}");
    }
    let hits = DockArea::<Panel>::hit_rects(&ctx, egui::Id::unique("siliconcraft-workspace"));
    let visible: Vec<_> = hits
        .into_iter()
        .filter_map(|(hit, _)| match hit {
            Hit::Tab(panel) => Some(panel),
            _ => None,
        })
        .collect();
    for panel in [
        Panel::TimingPaths,
        Panel::SlackHistogram,
        Panel::Diagnostics,
        Panel::History,
        Panel::Metrics,
        Panel::Console,
    ] {
        assert!(
            visible.contains(&panel),
            "{panel:?} missing from {visible:?}"
        );
    }
}

#[test]
fn header_menu_maximize_item_emits_craft_event() {
    struct Empty;
    impl crate::docking::PanelContent<Panel> for Empty {
        fn body(&mut self, _ui: &mut egui::Ui, _panel: &Panel) {}
    }
    let ctx = egui::Context::default();
    theme::install_fonts(&ctx);
    crate::icons::install(&ctx);
    theme::apply(&ctx, Brightness::MediumDark);
    let workspace = Workspace::default();
    crate::docking::queue_maximize_menu_action(&ctx, Panel::Layers);
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1_046.0, 760.0),
        )),
        ..Default::default()
    };
    let mut dock = None;
    let mut frame = ctx.run_ui(input, |ui| {
        dock = Some(crate::docking::show_with(
            ui,
            &workspace,
            &mut Empty,
            Brightness::MediumDark,
            crate::docking::DockView::default(),
        ));
    });
    frame.textures_delta.clear();
    let output = dock.expect("dock output");
    assert_eq!(
        output.events,
        vec![crate::docking::DockEvent::ToggleMaximize {
            panel: Panel::Layers
        }]
    );
    assert_eq!(
        output.actions,
        Vec::<craft_ui::docking::Action<Panel>>::new()
    );
}

#[test]
fn menu_decoding_rejects_parameters_and_unknown_commands() {
    assert_eq!(
        menu::decode(&CommandRef::new("view.fit")),
        Some(Action::FitView)
    );
    assert_eq!(
        menu::decode(&CommandRef::new("panel.hierarchy")),
        Some(Action::ShowPanel(Panel::Hierarchy))
    );
    assert_eq!(
        menu::decode(&CommandRef::new("theme.mediumLight")),
        Some(Action::SetBrightness(Brightness::MediumLight))
    );
    assert_eq!(
        menu::decode(&CommandRef::with_params(
            "view.fit",
            serde_json::json!({"x":1})
        )),
        None
    );
    assert_eq!(menu::decode(&CommandRef::new("engine.place")), None);
}

/// Every panel has an icon of its own, so no two tabs look alike, and each icon is in the set.
#[test]
fn no_two_panels_share_an_icon() {
    let mut seen = std::collections::BTreeMap::new();
    for panel in Panel::ALL {
        let name = panel.icon_name();
        if let Some(other) = seen.insert(name, panel) {
            panic!("{other:?} and {panel:?} both use the icon {name}");
        }
    }
    for panel in Panel::ALL {
        assert!(
            crate::icons::exists(panel.icon_name()),
            "{panel:?} has no icon {} in the set",
            panel.icon_name()
        );
    }
}

/// Takes the DRC panel out of every list.
fn strip(v: &mut serde_json::Value) {
    match v {
        serde_json::Value::Array(a) => {
            a.retain(|x| x != "Drc");
            a.iter_mut().for_each(strip);
        }
        serde_json::Value::Object(o) => o.values_mut().for_each(strip),
        _ => {}
    }
}

/// The group of the DRC panel without it, with Diagnostics active.
fn edit(v: &mut serde_json::Value) {
    match v {
        serde_json::Value::Object(o) => {
            if let Some(serde_json::Value::Array(p)) = o.get_mut("panels")
                && p.iter().any(|x| x == "Drc")
            {
                p.retain(|x| x != "Drc");
                let d = p.iter().position(|x| x == "Diagnostics").unwrap();
                o.insert("active".into(), serde_json::json!(d));
                return;
            }
            o.values_mut().for_each(edit);
        }
        serde_json::Value::Array(a) => a.iter_mut().for_each(edit),
        _ => {}
    }
}

/// The group of the DRC panel and its active tab.
fn find(v: &serde_json::Value) -> Option<(Vec<String>, usize)> {
    match v {
        serde_json::Value::Object(o) => {
            if let Some(serde_json::Value::Array(p)) = o.get("panels")
                && p.iter().any(|x| x == "Drc")
            {
                let names = p.iter().map(|x| x.as_str().unwrap().to_owned()).collect();
                return Some((
                    names,
                    usize::try_from(o["active"].as_u64().unwrap()).unwrap(),
                ));
            }
            o.values().find_map(find)
        }
        serde_json::Value::Array(a) => a.iter().find_map(find),
        _ => None,
    }
}

/// A workspace saved before a panel existed loads with the panel in its default group, next to
/// its neighbour there, and the active tab of the group unchanged; no error.
#[test]
fn a_saved_workspace_without_a_new_panel_gets_it_at_its_default_place() {
    let saved = Workspace::default().to_json().unwrap();
    let mut old: serde_json::Value = serde_json::from_str(&saved).unwrap();
    // Take the DRC panel out of every list of the saved layout, as a file of an older build.
    strip(&mut old["layout"]);
    assert!(!old.to_string().contains("\"Drc\""));
    let loaded = Workspace::from_json(&old.to_string()).expect("an older layout loads");
    assert!(loaded.layout().contains(&Panel::Drc));
    // In the bottom tabs, after the Clock Tree, where the default has it.
    let lists = super::docking::panel_lists_for_test(loaded.layout());
    let bottom = lists
        .iter()
        .find(|l| l.contains(&Panel::Drc))
        .expect("a group holds it");
    let i = bottom.iter().position(|p| *p == Panel::Drc).unwrap();
    assert_eq!(bottom[i - 1], Panel::ClockTree);
    // Saved again, it is the default layout.
    assert_eq!(loaded.to_json().unwrap(), saved);
}

/// A new panel inserted before the active tab of its group keeps that tab active.
#[test]
fn a_joined_panel_keeps_the_active_tab_of_its_group() {
    let saved = Workspace::default().to_json().unwrap();
    let mut old: serde_json::Value = serde_json::from_str(&saved).unwrap();
    // The bottom group with the Diagnostics tab active and no DRC panel.
    edit(&mut old["layout"]);
    let loaded = Workspace::from_json(&old.to_string()).unwrap();
    let json: serde_json::Value = serde_json::from_str(&loaded.to_json().unwrap()).unwrap();
    let (names, active) = find(&json["layout"]).unwrap();
    assert_eq!(names[active], "Diagnostics", "{names:?}");
}
