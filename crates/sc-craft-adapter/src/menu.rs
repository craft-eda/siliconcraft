//! One Craft menu tree for the native Mac menu and the Linux window bar.

use craft_keymap::{Active, Bindable, Binding, Chord, Key, Keymap, Mods, Platform, Scope, Scopes};
use craft_menu::{
    CommandRef, Item, ItemRole, LayoutOptions, Menu, MenuBar, MenuBarUi, MenuRole, Node, Target,
};

use crate::docking::{Panel, Workspace};
use crate::theme::Brightness;

pub use craft_menu::Gate;

/// Dispatch application shortcuts through Craft's layout and text-focus rules.
pub fn shortcuts(
    input: &mut egui::InputState,
    text_editing: bool,
    native_installed: bool,
) -> Vec<Action> {
    shortcuts_matching(input, text_editing, native_installed, |_| true)
}

fn shortcuts_matching(
    input: &mut egui::InputState,
    text_editing: bool,
    native_installed: bool,
    mut accept: impl FnMut(Action) -> bool,
) -> Vec<Action> {
    let mut catalog: Vec<Bindable> = canvas_bindings()
        .into_iter()
        .map(|(action, label, chords)| {
            chords.into_iter().fold(
                Bindable::new(action.id(), label, Scope::app()),
                |b, chord| b.with_default(Binding::new(chord)),
            )
        })
        .collect();
    if !native_installed {
        for (action, key) in [
            (Action::OpenCheckpoint, Key::O),
            (Action::CloseWindow, Key::W),
        ] {
            catalog.push(
                Bindable::new(action.id(), action.id(), Scope::app())
                    .with_default(Binding::new(Chord::new(Mods::CMD, key))),
            );
        }
    }
    let keymap = Keymap::new(catalog, Scopes::new(), Platform::current());
    craft_keymap::egui::Dispatcher::new()
        .dispatch_filtered(
            input,
            &keymap,
            &Active {
                typing: text_editing,
                ..Active::NONE
            },
            |hit| decode(&hit.command).is_some_and(&mut accept),
        )
        .iter()
        .filter_map(|hit| decode(&hit.command))
        .collect()
}

/// Dispatch the keys of the canvas tools and view actions (`canvas_bindings`) alone. The window
/// that has a native menu gets them from [`shortcuts`] instead.
pub fn canvas_shortcuts(input: &mut egui::InputState, text_editing: bool) -> Vec<Action> {
    // No key of the canvas fires while a text field has the keyboard, with or without Command.
    if text_editing {
        return Vec::new();
    }
    shortcuts_matching(input, text_editing, true, Action::is_canvas)
}

/// The tools of the canvas that a key can take.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CanvasTool {
    Select,
    SelectHierarchy,
    Pan,
    Zoom,
    Ruler,
}

/// The one registry of the keys of the canvas: the action, its name and its chords, in the order
/// they are shown. Adobe's defaults where there is one (V select, A direct select, H hand, Z zoom,
/// I ruler, Cmd+0 fit on screen, Cmd+= and Cmd+- zoom), and L for the fly-lines.
#[must_use]
pub fn canvas_bindings() -> Vec<(Action, &'static str, Vec<Chord>)> {
    let plain = |k| Chord::new(Mods::default(), k);
    vec![
        (
            Action::Tool(CanvasTool::Select),
            "Select",
            vec![plain(Key::V)],
        ),
        (
            Action::Tool(CanvasTool::SelectHierarchy),
            "Select hierarchy",
            vec![plain(Key::A)],
        ),
        (Action::Tool(CanvasTool::Pan), "Pan", vec![plain(Key::H)]),
        (Action::Tool(CanvasTool::Zoom), "Zoom", vec![plain(Key::Z)]),
        (
            Action::Tool(CanvasTool::Ruler),
            "Ruler",
            vec![plain(Key::I)],
        ),
        (
            Action::ClearRulers,
            "Clear rulers",
            vec![Chord::new(Mods::SHIFT, Key::I)],
        ),
        (
            Action::FitView,
            "Fit",
            vec![plain(Key::F), Chord::new(Mods::CMD, Key::Num0)],
        ),
        (
            Action::ZoomIn,
            "Zoom in",
            vec![
                Chord::new(Mods::CMD, Key::Equals),
                Chord::new(Mods::CMD, Key::Plus),
            ],
        ),
        (
            Action::ZoomOut,
            "Zoom out",
            vec![Chord::new(Mods::CMD, Key::Minus)],
        ),
        (Action::FlyLines, "Fly-lines", vec![plain(Key::L)]),
    ]
}

/// The keys of `action` for a tooltip on this platform, `V` or `F, Cmd+0`; empty without one.
#[must_use]
pub fn keys_text(action: Action) -> String {
    canvas_bindings()
        .into_iter()
        .find(|(a, ..)| *a == action)
        .map(|(_, _, chords)| {
            // The second chord of a zoom step (the plus key) is the same key on another layout.
            chords
                .iter()
                .take(if action == Action::ZoomIn {
                    1
                } else {
                    usize::MAX
                })
                .map(|c| c.display(Platform::current()))
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default()
}

/// Consume the detached window's close command before Craft forwards other keys.
pub(crate) fn close_detached_window(ctx: &egui::Context) {
    let text_editing = ctx.text_edit_focused();
    let actions = ctx.input_mut(|input| {
        shortcuts_matching(input, text_editing, false, |action| {
            action == Action::CloseWindow
        })
    });
    if !actions.is_empty() {
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }
}

/// Commands local to the fixture workstation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    OpenCheckpoint,
    OpenServer,
    CloseWindow,
    Quit,
    FitView,
    Tool(CanvasTool),
    ClearRulers,
    ZoomIn,
    ZoomOut,
    FlyLines,
    ShowPanel(Panel),
    ResetLayout,
    SetBrightness(Brightness),
}

impl Action {
    /// A key of the canvas (`canvas_bindings`).
    #[must_use]
    pub fn is_canvas(self) -> bool {
        canvas_bindings().iter().any(|(a, ..)| *a == self)
    }

    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::OpenCheckpoint => "file.openCheckpoint",
            Self::OpenServer => "file.openServer",
            Self::CloseWindow => "file.closeWindow",
            Self::Quit => "app.quit",
            Self::FitView => "view.fit",
            Self::Tool(CanvasTool::Select) => "tool.select",
            Self::Tool(CanvasTool::SelectHierarchy) => "tool.selectHierarchy",
            Self::Tool(CanvasTool::Pan) => "tool.pan",
            Self::Tool(CanvasTool::Zoom) => "tool.zoom",
            Self::Tool(CanvasTool::Ruler) => "tool.ruler",
            Self::ClearRulers => "view.clearRulers",
            Self::ZoomIn => "view.zoomIn",
            Self::ZoomOut => "view.zoomOut",
            Self::FlyLines => "view.flyLines",
            Self::ShowPanel(Panel::Canvas) => "panel.canvas",
            Self::ShowPanel(Panel::Layers) => "panel.layers",
            Self::ShowPanel(Panel::Hierarchy) => "panel.hierarchy",
            Self::ShowPanel(Panel::Properties) => "panel.properties",
            Self::ShowPanel(Panel::Diagnostics) => "panel.diagnostics",
            Self::ShowPanel(Panel::History) => "panel.history",
            Self::ShowPanel(Panel::Metrics) => "panel.metrics",
            Self::ShowPanel(Panel::Console) => "panel.console",
            Self::ShowPanel(Panel::TimingPaths) => "panel.timingPaths",
            Self::ShowPanel(Panel::SlackHistogram) => "panel.slackHistogram",
            Self::ShowPanel(Panel::PathInspector) => "panel.pathInspector",
            Self::ShowPanel(Panel::ClockTree) => "panel.clockTree",
            Self::ShowPanel(Panel::Drc) => "panel.drc",
            Self::ResetLayout => "workspace.reset",
            Self::SetBrightness(Brightness::Dark) => "theme.dark",
            Self::SetBrightness(Brightness::MediumDark) => "theme.mediumDark",
            Self::SetBrightness(Brightness::MediumLight) => "theme.mediumLight",
            Self::SetBrightness(Brightness::Light) => "theme.light",
        }
    }
}

#[must_use]
pub fn decode(command: &CommandRef) -> Option<Action> {
    if !command.params.is_null() {
        return None;
    }
    let action = match command.id.as_str() {
        "file.openCheckpoint" => Action::OpenCheckpoint,
        "file.openServer" => Action::OpenServer,
        "file.closeWindow" => Action::CloseWindow,
        "app.quit" => Action::Quit,
        "view.fit" => Action::FitView,
        "tool.select" => Action::Tool(CanvasTool::Select),
        "tool.selectHierarchy" => Action::Tool(CanvasTool::SelectHierarchy),
        "tool.pan" => Action::Tool(CanvasTool::Pan),
        "tool.zoom" => Action::Tool(CanvasTool::Zoom),
        "tool.ruler" => Action::Tool(CanvasTool::Ruler),
        "view.clearRulers" => Action::ClearRulers,
        "view.zoomIn" => Action::ZoomIn,
        "view.zoomOut" => Action::ZoomOut,
        "view.flyLines" => Action::FlyLines,
        "workspace.reset" => Action::ResetLayout,
        "panel.canvas" => Action::ShowPanel(Panel::Canvas),
        "panel.layers" => Action::ShowPanel(Panel::Layers),
        "panel.hierarchy" => Action::ShowPanel(Panel::Hierarchy),
        "panel.properties" => Action::ShowPanel(Panel::Properties),
        "panel.diagnostics" => Action::ShowPanel(Panel::Diagnostics),
        "panel.history" => Action::ShowPanel(Panel::History),
        "panel.metrics" => Action::ShowPanel(Panel::Metrics),
        "panel.console" => Action::ShowPanel(Panel::Console),
        "panel.timingPaths" => Action::ShowPanel(Panel::TimingPaths),
        "panel.slackHistogram" => Action::ShowPanel(Panel::SlackHistogram),
        "panel.pathInspector" => Action::ShowPanel(Panel::PathInspector),
        "panel.clockTree" => Action::ShowPanel(Panel::ClockTree),
        "panel.drc" => Action::ShowPanel(Panel::Drc),
        "theme.dark" => Action::SetBrightness(Brightness::Dark),
        "theme.mediumDark" => Action::SetBrightness(Brightness::MediumDark),
        "theme.mediumLight" => Action::SetBrightness(Brightness::MediumLight),
        "theme.light" => Action::SetBrightness(Brightness::Light),
        _ => return None,
    };
    Some(action)
}

fn item(action: Action, label: &'static str) -> Node {
    Node::Item(Item::new(action.id(), label))
}

fn shortcut_item(action: Action, label: &'static str, key: Key) -> Node {
    let mut item = Item::new(action.id(), label).shortcut(Chord::new(Mods::CMD, key));
    // These keys belong to this local menu command, including while a text field has focus.
    item.layout_shortcut = true;
    Node::Item(item)
}

/// Build from current UI state. Craft decides platform placement and system items.
#[must_use]
pub fn bar(workspace: &Workspace, brightness: Brightness) -> MenuBar {
    let file = Menu::new(
        "File",
        vec![
            shortcut_item(Action::OpenCheckpoint, "Open checkpoint…", Key::O),
            item(Action::OpenServer, "Open server…"),
            Node::Separator,
            shortcut_item(Action::CloseWindow, "Close Window", Key::W),
            Node::Item(Item::new(Action::Quit.id(), "Quit SiliconCraft").role(ItemRole::Quit)),
        ],
    )
    .role(MenuRole::File);
    let appearance = Node::submenu(
        "Appearance",
        Brightness::ALL
            .into_iter()
            .map(|choice| {
                Node::Item(
                    Item::new(Action::SetBrightness(choice).id(), choice.label())
                        .radio(choice == brightness),
                )
            })
            .collect(),
    )
    .role(ItemRole::Appearance);
    let view =
        Menu::new("View", vec![item(Action::FitView, "Fit"), appearance]).role(MenuRole::View);
    let mut window = vec![item(Action::ResetLayout, "Reset Layout"), Node::Separator];
    for panel in Panel::ALL
        .into_iter()
        .filter(|panel| *panel != Panel::Canvas)
    {
        window.push(Node::Item(
            Item::new(Action::ShowPanel(panel).id(), panel.label())
                .check(workspace.layout().contains(&panel)),
        ));
    }
    MenuBar {
        menus: vec![
            file,
            view,
            Menu::new("Window", window).role(MenuRole::Window),
        ],
        documents: Vec::new(),
    }
}

#[must_use]
pub fn platform_bar(workspace: &Workspace, brightness: Brightness) -> MenuBar {
    craft_menu::layout(
        &bar(workspace, brightness),
        Target::current(),
        &LayoutOptions::new(crate::brand::APP_NAME),
    )
    .bar
}

/// Draw once inside the window when no native menu bar was installed.
pub fn show_in_window(
    ui: &mut egui::Ui,
    workspace: &Workspace,
    brightness: Brightness,
    native_installed: bool,
) -> Vec<Action> {
    if native_installed {
        return Vec::new();
    }
    let bar = platform_bar(workspace, brightness);
    let text_editing = ui.ctx().text_edit_focused();
    let mut actions = ui
        .ctx()
        .input_mut(|input| shortcuts(input, text_editing, false));
    actions.extend(
        MenuBarUi::new(&bar)
            .gate(Gate::default())
            .show(ui)
            .iter()
            .filter_map(decode)
            .collect::<Vec<_>>(),
    );
    actions
}

#[cfg(target_os = "macos")]
pub type NativeMenu = craft_menu::NativeMenu;

#[cfg(not(target_os = "macos"))]
pub struct NativeMenu;

/// Install once from eframe's app creator on the macOS main thread.
#[cfg(target_os = "macos")]
#[must_use]
pub fn install_native(
    ctx: &egui::Context,
    workspace: &Workspace,
    brightness: Brightness,
) -> Option<NativeMenu> {
    craft_menu::mac::install(ctx, &platform_bar(workspace, brightness))
}

#[cfg(not(target_os = "macos"))]
#[must_use]
pub fn install_native(
    _ctx: &egui::Context,
    _workspace: &Workspace,
    _brightness: Brightness,
) -> Option<NativeMenu> {
    None
}

#[cfg(target_os = "macos")]
pub fn native_raw_input(menu: &mut NativeMenu, raw: &mut egui::RawInput) {
    menu.raw_input(raw);
}

#[cfg(not(target_os = "macos"))]
pub fn native_raw_input(_menu: &mut NativeMenu, _raw: &mut egui::RawInput) {}

#[cfg(target_os = "macos")]
pub fn take_native(menu: &mut NativeMenu, ctx: &egui::Context) -> Vec<Action> {
    menu.take_clicks(ctx).iter().filter_map(decode).collect()
}

#[cfg(not(target_os = "macos"))]
pub fn take_native(_menu: &mut NativeMenu, _ctx: &egui::Context) -> Vec<Action> {
    Vec::new()
}

#[cfg(target_os = "macos")]
pub fn sync_native(
    menu: &mut NativeMenu,
    workspace: &Workspace,
    brightness: Brightness,
    gate: Gate,
) {
    menu.set_gate(gate);
    menu.sync(craft_menu::layout(
        &bar(workspace, brightness),
        Target::Mac,
        &LayoutOptions::new(crate::brand::APP_NAME),
    ));
}

#[cfg(not(target_os = "macos"))]
pub fn sync_native(
    _menu: &mut NativeMenu,
    _workspace: &Workspace,
    _brightness: Brightness,
    _gate: Gate,
) {
}

#[cfg(test)]
mod shortcut_tests {
    use super::*;

    fn press(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    fn keys(events: Vec<egui::Event>, typing: bool) -> Vec<Action> {
        let mut input = egui::InputState::default();
        input.events = events;
        canvas_shortcuts(&mut input, typing)
    }

    #[test]
    fn each_canvas_key_takes_its_tool_or_action() {
        use egui::{Key, Modifiers};
        let cmd = Modifiers::COMMAND;
        let none = Modifiers::NONE;
        let cases = [
            (Key::V, none, Action::Tool(CanvasTool::Select)),
            (Key::A, none, Action::Tool(CanvasTool::SelectHierarchy)),
            (Key::H, none, Action::Tool(CanvasTool::Pan)),
            (Key::Z, none, Action::Tool(CanvasTool::Zoom)),
            (Key::I, none, Action::Tool(CanvasTool::Ruler)),
            (Key::I, Modifiers::SHIFT, Action::ClearRulers),
            (Key::F, none, Action::FitView),
            (Key::Num0, cmd, Action::FitView),
            (Key::Equals, cmd, Action::ZoomIn),
            (Key::Minus, cmd, Action::ZoomOut),
            (Key::L, none, Action::FlyLines),
        ];
        for (key, m, want) in cases {
            assert_eq!(keys(vec![press(key, m)], false), vec![want], "{key:?}");
            assert!(keys(vec![press(key, m)], true).is_empty(), "typing {key:?}");
        }
        // The old ruler key is free, and other modifiers do not fire a plain key.
        assert!(keys(vec![press(Key::K, none)], false).is_empty());
        assert!(keys(vec![press(Key::V, Modifiers::ALT)], false).is_empty());
    }

    #[test]
    fn no_two_canvas_actions_share_a_chord_and_the_tooltips_show_the_keys() {
        let mut seen = std::collections::BTreeSet::new();
        for (_, _, chords) in canvas_bindings() {
            for c in chords {
                assert!(seen.insert(c.portable()), "{} is bound twice", c.portable());
            }
        }
        assert_eq!(keys_text(Action::Tool(CanvasTool::Select)), "V");
        assert!(keys_text(Action::FitView).starts_with('F'));
        assert!(keys_text(Action::FitView).contains('0'));
        assert_eq!(keys_text(Action::OpenCheckpoint), "");
    }

    #[test]
    fn shortcut_dispatch_preserves_text_focus_and_native_ownership() {
        for typing in [false, true] {
            let mut input = egui::InputState::default();
            input.events = vec![
                press(egui::Key::O, egui::Modifiers::COMMAND),
                press(egui::Key::W, egui::Modifiers::COMMAND),
                press(egui::Key::F, egui::Modifiers::NONE),
            ];
            let original = input.events.clone();
            assert_eq!(
                shortcuts(&mut input, typing, true),
                if typing {
                    vec![]
                } else {
                    vec![Action::FitView]
                }
            );
            assert_eq!(
                input.events,
                if typing {
                    original.clone()
                } else {
                    original[..2].to_vec()
                }
            );
            assert_eq!(
                shortcuts(&mut input, typing, false),
                vec![Action::OpenCheckpoint, Action::CloseWindow]
            );
            assert_eq!(
                input.events,
                if typing {
                    original[2..].to_vec()
                } else {
                    vec![]
                }
            );
        }
    }

    #[test]
    fn fallback_runs_the_advertised_open_shortcut() {
        let ctx = egui::Context::default();
        let mut actions = Vec::new();
        let mut output = ctx.run_ui(
            egui::RawInput {
                events: vec![egui::Event::Key {
                    key: egui::Key::O,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::COMMAND,
                }],
                ..Default::default()
            },
            |ui| {
                actions = show_in_window(ui, &Workspace::default(), Brightness::default(), false);
            },
        );
        output.textures_delta.clear();
        assert_eq!(actions, vec![Action::OpenCheckpoint]);
    }
}
