//! Left canvas tool rail, including the source toolbar's column toggle and float grip.

use egui::{CornerRadius, Sense, Stroke, pos2, vec2};

use crate::app::Tool;
use sc_craft_adapter::{icons, theme};

const TOOL_WIDTH: f32 = 36.0;
const TOOL_PITCH: f32 = 30.0;
const TOOL_HEIGHT: f32 = TOOL_PITCH - 1.0;
const DOCK_WIDTH: f32 = 54.0;
/// The icon of the fly-lines toggle: its own, not one of a panel.
const FLY_ICON: &str = "eda-flyline";

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct State {
    double_column: bool,
    floating: Option<egui::Pos2>,
    grab_offset: Option<egui::Vec2>,
    original_floating: Option<Position>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Position {
    Docked,
    Floating(egui::Pos2),
}

impl State {
    pub(crate) const fn columns(&self) -> usize {
        if self.double_column { 2 } else { 1 }
    }

    pub(crate) fn toggle_columns(&mut self) {
        self.double_column = !self.double_column;
    }

    pub(crate) const fn floating_position(&self) -> Option<egui::Pos2> {
        self.floating
    }

    #[cfg(test)]
    pub(crate) fn float_at(&mut self, position: egui::Pos2) {
        self.floating = Some(position);
    }

    pub(crate) fn finish_drag(&mut self, position: egui::Pos2, docked: bool) {
        self.grab_offset = None;
        self.original_floating = None;
        self.floating = (!docked).then_some(position);
    }

    fn begin_drag(&mut self, pointer: egui::Pos2, top_left: egui::Pos2) {
        self.grab_offset = Some(pointer - top_left);
        self.original_floating = Some(self.floating.map_or(Position::Docked, Position::Floating));
    }

    fn cancel_drag(&mut self) {
        if let Some(original) = self.original_floating.take() {
            self.floating = match original {
                Position::Docked => None,
                Position::Floating(position) => Some(position),
            };
        }
        self.grab_offset = None;
    }
}

#[derive(Default)]
pub(crate) struct Output {
    pub(crate) selected: Option<Tool>,
    pub(crate) fit: bool,
    pub(crate) clear_rulers: bool,
    /// The fly-line toggle was pressed.
    pub(crate) fly: bool,
}

pub(crate) fn width(state: &State) -> f32 {
    if state.columns() == 2 {
        86.0
    } else {
        DOCK_WIDTH
    }
}

pub(crate) fn clamp(position: egui::Pos2, size: egui::Vec2, screen: egui::Rect) -> egui::Pos2 {
    let position = if position.x.is_finite() && position.y.is_finite() {
        position
    } else {
        screen.min
    };
    let max_x = (screen.right() - size.x).max(screen.left());
    let max_y = (screen.bottom() - size.y).max(screen.top());
    pos2(
        position.x.clamp(screen.left(), max_x),
        position.y.clamp(screen.top(), max_y),
    )
}

#[allow(
    clippy::too_many_lines,
    reason = "one rail: the grip, the tools and the actions in order"
)]
pub(crate) fn show(
    ui: &mut egui::Ui,
    state: &mut State,
    active: Tool,
    fly: crate::netview::FlyMode,
    tokens: &theme::Tokens,
) -> Output {
    let mut output = Output::default();
    if state.floating.is_none() {
        ui.set_min_size(ui.available_size());
    }
    ui.spacing_mut().item_spacing = egui::Vec2::ZERO;

    let bounds = ui.max_rect();
    let width = ui.available_width();
    let (header, header_response) =
        ui.allocate_exact_size(vec2(width, 14.0), Sense::click_and_drag());
    ui.painter().rect_filled(header, 0.0, tokens.tab_strip);
    let color = if header_response.hovered() {
        tokens.text_strong
    } else {
        tokens.text
    };
    paint_chevrons(
        ui,
        egui::Rect::from_min_size(header.left_top() + vec2(3.0, 2.0), vec2(10.0, 10.0)),
        state.columns() == 2,
        color,
    );
    if header_response.clicked() {
        state.toggle_columns();
    }

    let (grip, grip_response) = ui.allocate_exact_size(vec2(width, 6.0), Sense::click_and_drag());
    for row in 0..6_u8 {
        let y = grip.top() + 1.5 + f32::from(row) * 0.6;
        ui.painter().line_segment(
            [
                pos2(grip.center().x - 9.0, y),
                pos2(grip.center().x + 9.0, y),
            ],
            Stroke::new(0.4, tokens.text_disabled),
        );
    }

    start_drag(state, ui.ctx(), &header_response, bounds);
    start_drag(state, ui.ctx(), &grip_response, bounds);
    track_drag(state, ui.ctx(), bounds, tokens);
    header_response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::Role::Button,
            ui.is_enabled(),
            "Toggle single/double column",
        )
    });
    header_response.on_hover_text("Toggle single/double column");
    let grip_label = if state.floating.is_some() {
        "Drag to the window's left edge to dock"
    } else {
        "Drag to float the toolbar"
    };
    grip_response
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), grip_label));
    grip_response
        .on_hover_cursor(egui::CursorIcon::Grab)
        .on_hover_text(grip_label);

    let cols = state.columns();
    let tools = [
        Tool::Select,
        Tool::SelectHierarchy,
        Tool::Pan,
        Tool::Zoom,
        Tool::Ruler,
    ];
    if cols == 1 {
        for tool in tools {
            tool_button(ui, tool, active, tokens, &mut output, false);
        }
    } else {
        for row in tools.chunks(2) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                ui.add_space((bounds.center().x - TOOL_WIDTH - ui.cursor().min.x).max(0.0));
                for tool in row {
                    tool_button(ui, *tool, active, tokens, &mut output, true);
                }
                if row.len() == 1 {
                    ui.allocate_exact_size(vec2(TOOL_WIDTH, TOOL_HEIGHT), Sense::hover());
                }
            });
        }
    }
    ui.add_space(4.0);
    ui.separator();
    let fit_label = format!(
        "Fit view ({})",
        sc_craft_adapter::menu::keys_text(sc_craft_adapter::menu::Action::FitView)
    );
    button(
        ui,
        Button {
            icon: "frame",
            label: &fit_label,
            selected: false,
            action: Some(Action::Fit),
            tool: None,
            narrow: false,
        },
        tokens,
        &mut output,
    );
    let fly_label = format!(
        "Fly-lines: {} (click to change, {})",
        fly.label(),
        sc_craft_adapter::menu::keys_text(sc_craft_adapter::menu::Action::FlyLines)
    );
    button(
        ui,
        Button {
            icon: FLY_ICON,
            label: &fly_label,
            selected: fly != crate::netview::FlyMode::Off,
            action: Some(Action::FlyLines),
            tool: None,
            narrow: false,
        },
        tokens,
        &mut output,
    );
    let clear_label = format!(
        "Clear rulers ({})",
        sc_craft_adapter::menu::keys_text(sc_craft_adapter::menu::Action::ClearRulers)
    );
    button(
        ui,
        Button {
            icon: "x",
            label: &clear_label,
            selected: false,
            action: Some(Action::ClearRulers),
            tool: None,
            narrow: false,
        },
        tokens,
        &mut output,
    );
    output
}

/// The source's `chevrons-left` and `chevrons-right` paths, scaled from its 24×24 SVG viewBox.
fn paint_chevrons(ui: &egui::Ui, rect: egui::Rect, left: bool, color: egui::Color32) {
    let paths = if left {
        [
            [(11.0, 17.0), (6.0, 12.0), (11.0, 7.0)],
            [(18.0, 17.0), (13.0, 12.0), (18.0, 7.0)],
        ]
    } else {
        [
            [(6.0, 17.0), (11.0, 12.0), (6.0, 7.0)],
            [(13.0, 17.0), (18.0, 12.0), (13.0, 7.0)],
        ]
    };
    let scale = rect.width() / 24.0;
    let point = |(x, y): (f32, f32)| pos2(rect.left() + x * scale, rect.top() + y * scale);
    let stroke = Stroke::new(2.0 * scale, color);
    for [start, middle, end] in paths {
        ui.painter()
            .line_segment([point(start), point(middle)], stroke);
        ui.painter()
            .line_segment([point(middle), point(end)], stroke);
    }
}

fn tool_button(
    ui: &mut egui::Ui,
    tool: Tool,
    active: Tool,
    tokens: &theme::Tokens,
    output: &mut Output,
    narrow: bool,
) {
    button(
        ui,
        Button {
            icon: tool.icon(),
            label: &tool.tooltip(),
            selected: active == tool,
            action: None,
            tool: Some(tool),
            narrow,
        },
        tokens,
        output,
    );
}

/// What a button of the rail that is not a tool does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Fit,
    ClearRulers,
    FlyLines,
}

#[derive(Clone, Copy)]
struct Button<'a> {
    action: Option<Action>,
    icon: &'a str,
    label: &'a str,
    selected: bool,
    tool: Option<Tool>,
    narrow: bool,
}

fn button(ui: &mut egui::Ui, button: Button<'_>, tokens: &theme::Tokens, output: &mut Output) {
    let row_width = if button.narrow {
        TOOL_WIDTH
    } else {
        ui.available_width()
    };
    let (row, _) = ui.allocate_exact_size(vec2(row_width, TOOL_HEIGHT), Sense::hover());
    let well = egui::Rect::from_center_size(row.center(), vec2(30.0, 27.5));
    let hit_rect = egui::Rect::from_center_size(row.center(), vec2(TOOL_WIDTH, TOOL_HEIGHT));
    let response = ui.interact(
        hit_rect,
        ui.make_persistent_id(button.label),
        Sense::click(),
    );
    let fill = if button.selected {
        tokens.tool_active
    } else if response.hovered() {
        tokens.hover
    } else {
        egui::Color32::TRANSPARENT
    };
    ui.painter().rect_filled(well, CornerRadius::same(6), fill);
    let icon_rect = egui::Rect::from_center_size(row.center(), vec2(18.0, 18.0));
    icons::paint(
        ui,
        button.icon,
        icon_rect,
        if button.selected {
            tokens.text_strong
        } else {
            tokens.icon
        },
    );
    let clicked = response.clicked();
    response.on_hover_text(button.label);
    if clicked {
        if let Some(tool) = button.tool {
            output.selected = Some(tool);
        } else {
            match button.action {
                Some(Action::ClearRulers) => output.clear_rulers = true,
                Some(Action::Fit) => output.fit = true,
                Some(Action::FlyLines) => output.fly = true,
                None => {}
            }
        }
    }
}

fn start_drag(
    state: &mut State,
    ctx: &egui::Context,
    response: &egui::Response,
    bounds: egui::Rect,
) {
    if !response.drag_started() {
        return;
    }
    let Some(pointer) = ctx.input(|i| i.pointer.press_origin()) else {
        return;
    };
    state.begin_drag(pointer, state.floating.unwrap_or(bounds.min));
}

fn track_drag(state: &mut State, ctx: &egui::Context, bounds: egui::Rect, tokens: &theme::Tokens) {
    let Some(offset) = state.grab_offset else {
        return;
    };
    if ctx.input(|input| !input.focused || input.key_pressed(egui::Key::Escape)) {
        state.cancel_drag();
        return;
    }
    let pointer = ctx.input(|i| i.pointer.interact_pos());
    if ctx.input(|i| i.pointer.primary_down()) {
        if let Some(pointer) = pointer {
            if state.floating.is_some() || !bounds.contains(pointer) {
                state.floating = Some(pointer - offset);
            }
            let zone = dock_zone(ctx);
            if state.floating.is_some() && zone.contains(pointer) {
                #[expect(deprecated, reason = "The drop target needs a stable layer identity")]
                let layer_id = egui::Id::new("toolbar-dock-target");
                ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, layer_id))
                    .rect_stroke(
                        zone.shrink(1.0),
                        CornerRadius::same(2),
                        Stroke::new(2.0, tokens.accent),
                        egui::StrokeKind::Inside,
                    );
            }
        }
    } else if ctx.input(|i| i.pointer.primary_released()) {
        if let Some(pointer) = pointer {
            if state.floating.is_some() {
                state.finish_drag(pointer - offset, dock_zone(ctx).contains(pointer));
            } else {
                state.grab_offset = None;
                state.original_floating = None;
            }
        } else {
            state.grab_offset = None;
            state.original_floating = None;
        }
    }
}

fn dock_zone(ctx: &egui::Context) -> egui::Rect {
    let screen = ctx.content_rect();
    egui::Rect::from_min_size(
        pos2(screen.left(), screen.top()),
        vec2(DOCK_WIDTH, screen.height()),
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn tool_button_uses_the_full_source_row_as_its_hit_target() {
        let ctx = egui::Context::default();
        ctx.style_mut_of(egui::Theme::Dark, |style| {
            style.interaction.interact_radius = 0.0;
        });
        ctx.style_mut_of(egui::Theme::Light, |style| {
            style.interaction.interact_radius = 0.0;
        });
        let at = pos2(1.0, 14.0);
        let mut selected = None;
        for pressed in [None, Some(true), Some(false)] {
            let mut frame = ctx.run_ui(
                egui::RawInput {
                    events: pressed.map_or_else(Vec::new, |pressed| {
                        vec![
                            egui::Event::PointerMoved(at),
                            egui::Event::PointerButton {
                                pos: at,
                                button: egui::PointerButton::Primary,
                                pressed,
                                modifiers: egui::Modifiers::NONE,
                            },
                        ]
                    }),
                    ..Default::default()
                },
                |ui| {
                    let mut output = super::Output::default();
                    super::tool_button(
                        ui,
                        crate::app::Tool::Pan,
                        crate::app::Tool::Select,
                        &sc_craft_adapter::theme::tokens(
                            sc_craft_adapter::theme::Brightness::MediumDark,
                        ),
                        &mut output,
                        true,
                    );
                    selected = selected.or(output.selected);
                },
            );
            frame.textures_delta.clear();
        }
        assert_eq!(selected, Some(crate::app::Tool::Pan));
    }

    /// A click on the fly-lines button gives `fly` and nothing else.
    #[test]
    fn the_flyline_button_asks_for_the_flyline_toggle_only() {
        let ctx = egui::Context::default();
        let tokens =
            sc_craft_adapter::theme::tokens(sc_craft_adapter::theme::Brightness::MediumDark);
        let mut state = State::default();
        let mut run = |events: Vec<egui::Event>, got: &mut super::Output| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    ui.set_max_width(super::width(&State::default()));
                    let o = super::show(
                        ui,
                        &mut state,
                        crate::app::Tool::Select,
                        crate::netview::FlyMode::Off,
                        &tokens,
                    );
                    got.fly |= o.fly;
                    got.fit |= o.fit;
                    got.clear_rulers |= o.clear_rulers;
                    got.selected = got.selected.or(o.selected);
                },
            );
            out.textures_delta.clear();
        };
        // Find the button by its hover text: the rail is a column of equal rows.
        let mut found = false;
        run(vec![], &mut super::Output::default());
        for y in (20..400_u16).step_by(15) {
            let at = pos2(27.0, f32::from(y));
            let mut probe = super::Output::default();
            let press = |pressed| egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            run(vec![egui::Event::PointerMoved(at)], &mut probe);
            run(vec![press(true)], &mut probe);
            run(vec![press(false)], &mut probe);
            if probe.fly {
                found = true;
                assert!(!probe.fit && !probe.clear_rulers && probe.selected.is_none());
                break;
            }
        }
        assert!(found, "no button of the rail asked for the fly-lines");
    }

    #[test]
    fn first_drag_motion_preserves_the_pressed_grip_offset() {
        let ctx = egui::Context::default();
        let mut state = State::default();
        let press = pos2(24.0, 17.0);
        let moved = pos2(220.0, 180.0);
        for events in [
            vec![],
            vec![
                egui::Event::PointerMoved(press),
                egui::Event::PointerButton {
                    pos: press,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            vec![egui::Event::PointerMoved(moved)],
        ] {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        pos2(0.0, 0.0),
                        egui::vec2(500.0, 400.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    ui.set_max_width(48.0);
                    super::show(
                        ui,
                        &mut state,
                        crate::app::Tool::Select,
                        crate::netview::FlyMode::default(),
                        &sc_craft_adapter::theme::tokens(
                            sc_craft_adapter::theme::Brightness::MediumDark,
                        ),
                    );
                },
            );
            output.textures_delta.clear();
        }
        let position = state
            .floating_position()
            .expect("dragging the grip floats the toolbar");
        assert!(
            position.x > 150.0 && position.y > 100.0,
            "the toolbar follows the first pointer motion instead of staying at its dock: {position:?}"
        );
    }
    #[test]
    fn floating_toolbar_shrinks_to_its_tools() {
        let ctx = egui::Context::default();
        let mut state = State::default();
        state.float_at(pos2(100.0, 100.0));
        let mut height = 0.0;
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    pos2(0.0, 0.0),
                    egui::vec2(500.0, 400.0),
                )),
                ..Default::default()
            },
            |ui| {
                ui.set_max_width(48.0);
                super::show(
                    ui,
                    &mut state,
                    crate::app::Tool::Select,
                    crate::netview::FlyMode::default(),
                    &sc_craft_adapter::theme::tokens(
                        sc_craft_adapter::theme::Brightness::MediumDark,
                    ),
                );
                height = ui.min_size().y;
            },
        );
        output.textures_delta.clear();
        assert!(
            height < 280.0,
            "floating toolbar must fit its seven controls, got {height}"
        );
    }

    use super::State;
    use egui::pos2;
    #[test]
    fn column_toggle_expands_to_two_source_widths() {
        let mut state = State::default();
        assert_eq!(super::width(&state), 54.0);
        state.toggle_columns();
        assert_eq!(super::width(&state), 86.0);
    }
    #[test]
    fn cancelled_float_restores_the_previous_docked_or_floating_position() {
        let mut state = State::default();
        state.begin_drag(pos2(8.0, 42.0), pos2(0.0, 34.0));
        state.floating = Some(pos2(70.0, 50.0));
        state.cancel_drag();
        assert_eq!(state.floating_position(), None);
        state.float_at(pos2(120.0, 80.0));
        state.begin_drag(pos2(130.0, 90.0), pos2(120.0, 80.0));
        state.floating = Some(pos2(260.0, 180.0));
        state.cancel_drag();
        assert_eq!(state.floating_position(), Some(pos2(120.0, 80.0)));
        assert_eq!(state.grab_offset, None);
    }
}
