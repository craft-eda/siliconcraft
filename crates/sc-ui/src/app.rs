use crate::toolbar;
use crate::{model::Model, panels::Panels, settings};
use sc_craft_adapter::{
    docking::{self, DockEvent, DockView, Panel, Workspace},
    icons, menu,
    theme::{self, Brightness},
    window,
};
use std::sync::Arc;

#[derive(Clone, Copy)]
struct IconButtonGeometry {
    size: egui::Vec2,
    icon_size: f32,
    well_size: egui::Vec2,
    corner_radius: u8,
}

const HOME_BUTTON: IconButtonGeometry = IconButtonGeometry {
    size: egui::vec2(20.0, 20.0),
    icon_size: 12.0,
    well_size: egui::vec2(20.0, 20.0),
    corner_radius: 5,
};

#[derive(Default)]
struct TitlebarIcon {
    texture: std::sync::OnceLock<Result<egui::TextureHandle, String>>,
}

impl TitlebarIcon {
    fn paint(&self, ui: &mut egui::Ui, diagnostics: &mut Vec<String>) -> egui::Rect {
        self.paint_bytes(ui, diagnostics, sc_craft_adapter::brand::TITLEBAR_ICON_PNG)
    }

    fn paint_bytes(
        &self,
        ui: &mut egui::Ui,
        diagnostics: &mut Vec<String>,
        bytes: &[u8],
    ) -> egui::Rect {
        let (mark, _) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::hover());
        let texture = self.texture.get_or_init(|| match decode_icon(bytes) {
            Ok(([width, height], rgba)) => Ok(ui.ctx().load_texture(
                "siliconcraft-titlebar",
                egui::ColorImage::from_rgba_unmultiplied([width, height], &rgba),
                egui::TextureOptions::LINEAR,
            )),
            Err(error) => {
                let message = format!("Title-bar icon could not be loaded: {error}");
                diagnostics.push(message.clone());
                Err(message)
            }
        });
        if let Ok(texture) = texture {
            ui.painter().image(
                texture.id(),
                mark,
                egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
                egui::Color32::WHITE,
            );
        }
        mark
    }
}
/// The direct canvas gestures exposed by the source-style tool rail.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum Tool {
    #[default]
    Select,
    Pan,
    Zoom,
    Ruler,
    SelectHierarchy,
}

impl Tool {
    /// The tool a canvas key takes.
    pub(super) const fn of_key(tool: sc_craft_adapter::menu::CanvasTool) -> Self {
        use sc_craft_adapter::menu::CanvasTool;
        match tool {
            CanvasTool::Select => Self::Select,
            CanvasTool::SelectHierarchy => Self::SelectHierarchy,
            CanvasTool::Pan => Self::Pan,
            CanvasTool::Zoom => Self::Zoom,
            CanvasTool::Ruler => Self::Ruler,
        }
    }

    /// The name and the key of the tool, for its tooltip: `Select (V)`.
    pub(super) fn tooltip(self) -> String {
        use sc_craft_adapter::menu::{Action, CanvasTool};
        let key = |t| sc_craft_adapter::menu::keys_text(Action::Tool(t));
        match self {
            Self::Select => format!("Select ({})", key(CanvasTool::Select)),
            Self::Pan => format!("Pan ({}, hold Space)", key(CanvasTool::Pan)),
            Self::Zoom => format!("Zoom ({})", key(CanvasTool::Zoom)),
            Self::Ruler => format!("Ruler ({})", key(CanvasTool::Ruler)),
            Self::SelectHierarchy => {
                format!("Select hierarchy ({})", key(CanvasTool::SelectHierarchy))
            }
        }
    }

    /// The tool a frame uses: Pan while Space is held and no text field takes the keys, else the
    /// stored tool. The stored tool is never changed by Space, so it is back on release.
    pub(crate) const fn effective(self, space_held: bool, typing: bool) -> Self {
        if space_held && !typing {
            Self::Pan
        } else {
            self
        }
    }

    /// A click with this tool picks a hierarchy; with the others it picks a cell or an object.
    pub(super) const fn picks_hierarchy(self) -> bool {
        matches!(self, Self::SelectHierarchy)
    }

    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Select => "Select",
            Self::Pan => "Pan",
            Self::Zoom => "Zoom",
            Self::Ruler => "Ruler",
            Self::SelectHierarchy => "Select hierarchy",
        }
    }
    pub(super) const fn icon(self) -> &'static str {
        match self {
            Self::Select => "dc-selection",
            Self::Pan => "hand",
            Self::Zoom => "zoom-in",
            Self::Ruler => "ruler",
            Self::SelectHierarchy => "eda-hierarchy",
        }
    }
}

/// The size and the RGBA pixels of a PNG icon.
#[cfg(not(target_arch = "wasm32"))]
fn decode_icon(bytes: &[u8]) -> Result<([usize; 2], Vec<u8>), String> {
    let icon = eframe::icon_data::from_png_bytes(bytes).map_err(|e| e.to_string())?;
    Ok(([icon.width as usize, icon.height as usize], icon.rgba))
}

/// The size and the RGBA pixels of a PNG icon (the browser build has no `eframe::icon_data`).
#[cfg(target_arch = "wasm32")]
fn decode_icon(bytes: &[u8]) -> Result<([usize; 2], Vec<u8>), String> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND);
    let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
    let mut buf = vec![0; reader.output_buffer_size().ok_or("the icon is too large")?];
    let info = reader.next_frame(&mut buf).map_err(|e| e.to_string())?;
    let px = &buf[..info.buffer_size()];
    let rgba = match info.color_type {
        png::ColorType::Rgba => px.to_vec(),
        png::ColorType::Rgb => px
            .chunks_exact(3)
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect(),
        other => return Err(format!("unsupported icon colour type {other:?}")),
    };
    Ok(([info.width as usize, info.height as usize], rgba))
}

/// The same native viewport is used by the app and the review capture.
///
/// # Errors
/// Returns the PNG decode error if the committed application icon is invalid.
#[cfg(not(target_arch = "wasm32"))]
pub fn native_options() -> Result<eframe::NativeOptions, Box<dyn std::error::Error>> {
    let icon = eframe::icon_data::from_png_bytes(sc_craft_adapter::brand::APP_ICON_PNG)?;
    Ok(eframe::NativeOptions {
        renderer: eframe::Renderer::Wgpu,
        viewport: window::decorate(
            egui::ViewportBuilder::default()
                .with_title(sc_craft_adapter::brand::APP_NAME)
                .with_icon(icon)
                .with_inner_size([1512.0, 982.0])
                .with_min_inner_size([900.0, 600.0])
                .with_drag_and_drop(true)
                .with_fullsize_content_view(true)
                .with_titlebar_shown(false)
                .with_title_shown(false),
        ),
        ..Default::default()
    })
}

#[cfg(test)]
fn fit_key(events: &[egui::Event], text_editing: bool) -> bool {
    let mut input = egui::InputState::default();
    input.events = events.to_vec();
    menu::shortcuts(&mut input, text_editing, true).contains(&menu::Action::FitView)
}

fn icon_button(
    ui: &mut egui::Ui,
    icon: &str,
    label: &str,
    selected: bool,
    t: &theme::Tokens,
    geometry: IconButtonGeometry,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(geometry.size, egui::Sense::click());
    let fill = if selected {
        t.tool_active
    } else if response.hovered() {
        t.hover
    } else {
        egui::Color32::TRANSPARENT
    };
    ui.painter().rect_filled(
        egui::Rect::from_center_size(rect.center(), geometry.well_size),
        egui::CornerRadius::same(geometry.corner_radius),
        fill,
    );
    let icon_rect = centered_icon_rect(rect, geometry.icon_size);
    icons::paint(
        ui,
        icon,
        icon_rect,
        if selected { t.text_strong } else { t.icon },
    );
    response.on_hover_text(label)
}

// Shared chrome composition; content describes the workstation's canvas tools.
/// The hint of the tool, for the first slot of the status bar.
fn tool_hint(tool: Tool) -> &'static str {
    match tool {
        Tool::Select => "Click to select an object · Drag to pan the layout",
        Tool::Pan => "Drag to pan the layout",
        Tool::Zoom => "Drag: zoom to box · Click: zoom in · Alt+click: zoom out · Esc: cancel",
        Tool::Ruler => {
            "Click: start, end, chain · Shift: level · Alt: no snap · Shift+I: clear · Esc: end · Middle: pan"
        }
        Tool::SelectHierarchy => crate::hier::PICK_HINT,
    }
}

/// What the selection slot of the status bar says: the kind and name of the picked object.
fn selection_text(model: &Model) -> String {
    let Some(c) = &model.conn else {
        return String::new();
    };
    crate::layers::view::selection_slot(&selected_text(c), &c.layers.picks())
}

/// What is selected, by the owner of Properties.
fn selected_text(c: &crate::model::Connected) -> String {
    match c.props_owner() {
        crate::model::PropsOwner::ClockTree => {
            if let Some(t) = crate::ctree::view::selection_text(&c.ctree) {
                return t;
            }
        }
        crate::model::PropsOwner::Marker => {
            if let Some(t) = crate::drc::view::selection_text(&c.drc) {
                return t;
            }
        }
        crate::model::PropsOwner::Hierarchy => {
            if let Some(t) = c.hier.status_text() {
                return t;
            }
        }
        crate::model::PropsOwner::Canvas => {
            if c.pick.is_none()
                && c.props.is_none()
                && let Some(t) = c.hier.status_text()
            {
                return t;
            }
        }
    }
    match (&c.props, &c.pick) {
        (Some(p), _) => format!("{} {}", p.kind, p.name),
        (None, Some(k)) => format!("{} {}", k.kind, k.id),
        (None, None) => String::new(),
    }
}

/// Sets the animation time of every style to the UI duration, or to 0 with reduced motion;
/// only when it differs (a theme change resets it).
fn sync_motion(ctx: &egui::Context, reduced: bool) {
    let want = if reduced {
        0.0
    } else {
        crate::kit::motion::UI_SECS
    };
    if crate::kit::motion::reduced(ctx) != reduced
        || (ctx.global_style().animation_time - want).abs() > f32::EPSILON
    {
        crate::kit::motion::set_reduced(ctx, reduced);
    }
}

/// What the status bar says about the connection.
fn connection_text(model: &Model) -> String {
    use crate::session::Link;
    if let Some(o) = &model.opening {
        return format!("Opening {}...", o.label);
    }
    let Some(c) = &model.conn else {
        return "Not connected".into();
    };
    let shared = c.session.shared();
    match shared.link {
        Link::Down(_) => "Disconnected, reconnecting".into(),
        Link::Up => {
            let st = shared.status.unwrap_or_default();
            let mut text = format!("{} · view {}", st.mode, st.epoch);
            if st.activity != "idle" && !st.activity.is_empty() {
                text.push_str(" · ");
                text.push_str(&st.activity);
            }
            if st.building {
                text.push_str(" · building");
            }
            text
        }
    }
}

fn centered_icon_rect(button: egui::Rect, side: f32) -> egui::Rect {
    egui::Rect::from_center_size(button.center(), egui::Vec2::splat(side))
}

fn menu_trigger(ui: &mut egui::Ui, label: &str, width: f32, t: &theme::Tokens) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 22.0), egui::Sense::click());
    ui.painter().rect_filled(
        rect,
        egui::CornerRadius::same(4),
        if response.hovered() { t.hover } else { t.panel },
    );
    ui.painter().text(
        rect.left_center() + egui::vec2(8.0, 0.0),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(12.0),
        t.text,
    );
    let chevron = egui::Rect::from_center_size(
        rect.right_center() - egui::vec2(11.0, 0.0),
        egui::vec2(12.0, 12.0),
    );
    icons::paint(ui, "chevron-down", chevron, t.icon);
    response
}

pub struct Workstation {
    workspace: Workspace,
    brightness: Brightness,
    model: Model,
    diagnostics: Vec<String>,
    persistence_blocked: bool,
    native_menu: Option<menu::NativeMenu>,
    dock_view: DockView,
    open_flyout: Option<Panel>,
    titlebar_movable: Option<bool>,
    titlebar_icon: TitlebarIcon,
    toolbar: toolbar::State,
    repaint: Arc<dyn Fn() + Send + Sync>,
}

impl Workstation {
    /// Opens a design at start, as the command line asked.
    pub fn open(&mut self, spec: crate::model::OpenSpec) {
        self.model.open(spec, Arc::clone(&self.repaint));
    }

    /// Shows the snapshot in `store` (the browser build): no other design can be opened.
    ///
    /// # Errors
    /// The metadata or the status of the snapshot is missing.
    pub fn open_snapshot(&mut self, store: Arc<crate::webnet::Store>) -> Result<(), String> {
        let session = crate::session::Session::open_snapshot(store, Arc::clone(&self.repaint))?;
        self.model.snapshot = true;
        let mut conn = crate::model::Connected::new(session, Arc::clone(&self.repaint));
        // The first view of a visitor: the routed layout, not the solid colour of the placement.
        conn.layers
            .apply_preset("Routing", &crate::layers::SavedPresets::default());
        conn.apply_layers();
        self.model.conn = Some(conn);
        self.model.fit_pending = true;
        Ok(())
    }

    fn open_dialog(&mut self) {
        // A snapshot is one design; there is no server to ask for another.
        self.model.dialog = !self.model.snapshot;
    }

    #[must_use]
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let saved = cc
            .storage
            .and_then(|storage| storage.get_string(settings::KEY));
        Self::initialize(cc, saved.as_deref())
    }

    fn initialize(cc: &eframe::CreationContext<'_>, saved: Option<&str>) -> Self {
        theme::install_fonts(&cc.egui_ctx);
        icons::install(&cc.egui_ctx);
        if let Some(render_state) = cc.wgpu_render_state.as_ref() {
            render_state.renderer.write().callback_resources.insert(
                crate::tiles::gpu::GpuState::new(
                    &render_state.device,
                    &render_state.queue,
                    render_state.target_format,
                ),
            );
        }
        let ctx = cc.egui_ctx.clone();
        let mut app = Self::from_saved(saved);
        app.repaint = Arc::new(move || ctx.request_repaint());
        theme::apply(&cc.egui_ctx, app.brightness);
        app.native_menu = menu::install_native(&cc.egui_ctx, &app.workspace, app.brightness);
        if cfg!(target_os = "macos") && app.native_menu.is_none() {
            app.diagnostics
                .push("Native menu installation failed; using the in-window menu.".into());
        }
        app
    }

    fn from_saved(saved: Option<&str>) -> Self {
        let mut app = Self {
            workspace: Workspace::default(),
            brightness: Brightness::default(),
            model: Model::default(),
            diagnostics: Vec::new(),
            persistence_blocked: false,
            native_menu: None,
            dock_view: DockView::default(),
            open_flyout: None,
            titlebar_movable: None,
            titlebar_icon: TitlebarIcon::default(),
            toolbar: toolbar::State::default(),
            repaint: Arc::new(|| {}),
        };
        if let Some(text) = saved {
            match settings::decode(text) {
                Ok(prefs) => {
                    app.brightness = prefs.brightness;
                    app.workspace = prefs.workspace;
                    app.model.view_rulers = prefs.view_rulers;
                    app.model.reduced_motion = prefs.reduced_motion;
                    app.model.layer_presets =
                        crate::layers::SavedPresets::load(&prefs.layer_presets);
                }
                Err(error) => {
                    app.diagnostics.push(format!(
                        "{error}. Saved settings are preserved. Reset Layout to replace them."
                    ));
                    app.persistence_blocked = true;
                }
            }
        }
        app
    }

    fn dispatch(&mut self, action: menu::Action, ctx: &egui::Context) {
        match action {
            menu::Action::OpenCheckpoint | menu::Action::OpenServer => self.open_dialog(),
            menu::Action::CloseWindow | menu::Action::Quit => {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            menu::Action::FitView => self.model.fit_pending = true,
            menu::Action::Tool(tool) => self.model.tool = Tool::of_key(tool),
            menu::Action::ClearRulers => {
                if let Some(c) = self.model.conn.as_mut() {
                    c.rulers.clear();
                }
            }
            menu::Action::ZoomIn => self.model.zoom_step = Some(2.0),
            menu::Action::ZoomOut => self.model.zoom_step = Some(0.5),
            menu::Action::FlyLines => {
                if let Some(c) = self.model.conn.as_mut() {
                    let next = c.links.mode.next();
                    c.set_fly(next);
                }
            }
            menu::Action::ShowPanel(panel) => {
                if let Err(error) = self.workspace.set_visible(panel, true) {
                    self.diagnostics.push(error.to_string());
                } else {
                    self.dock_view.raise = Some(panel);
                }
            }
            menu::Action::ResetLayout => {
                self.workspace.reset();
                self.persistence_blocked = false;
                self.diagnostics.clear();
                self.model.fit_pending = true;
                self.dock_view = DockView::default();
                self.open_flyout = None;
            }
            menu::Action::SetBrightness(brightness) => {
                self.brightness = brightness;
                theme::apply(ctx, brightness);
            }
        }
    }

    /// Open a registered panel in a screenshot review without stored preferences.
    pub fn review_panel(&mut self, panel: Panel, ctx: &egui::Context) {
        self.dispatch(menu::Action::ShowPanel(panel), ctx);
        ctx.request_repaint();
    }

    /// What the buttons of the rail asked for. The fly-lines button changes the fly-lines mode
    /// of the overlay and nothing of the panels.
    fn apply_toolbar(&mut self, output: &toolbar::Output, ctx: &egui::Context) {
        if output.fly
            && let Some(c) = self.model.conn.as_mut()
        {
            let next = c.links.mode.next();
            c.set_fly(next);
        }
        if let Some(tool) = output.selected {
            self.model.tool = tool;
        }
        if output.clear_rulers
            && let Some(c) = self.model.conn.as_mut()
        {
            c.rulers.clear();
        }
        if output.fit {
            self.dispatch(menu::Action::FitView, ctx);
        }
    }

    fn on_dock_event(&mut self, event: &DockEvent<Panel>) {
        match event {
            DockEvent::ToggleMaximize { panel } => {
                self.dock_view.maximized = if self.dock_view.maximized == Some(*panel) {
                    None
                } else {
                    Some(*panel)
                };
            }
            DockEvent::ToggleAutoCollapse => {
                self.dock_view.auto_collapse = !self.dock_view.auto_collapse;
            }
            DockEvent::FlyoutChanged { panel } => self.open_flyout = *panel,
            _ => {}
        }
    }
}

impl eframe::App for Workstation {
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw: &mut egui::RawInput) {
        if let Some(menu) = self.native_menu.as_mut() {
            menu::native_raw_input(menu, raw);
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "egui shell panels must be placed in one ordered pass"
    )]
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if let Some(c) = self.model.conn.as_mut() {
            c.clock = ctx.input(|i| i.time);
        }
        self.model.poll(&self.repaint);
        let mut actions = Vec::new();
        if let Some(c) = self.model.conn.as_mut() {
            if let Some(panel) = c.timing.take_raise() {
                actions.push(menu::Action::ShowPanel(panel));
            }
            // "Zoom to subtree" of the Clock Tree panel moves the canvas.
            if let Some(b) = c.ctree.take_zoom() {
                let target = crate::ctree::view::camera_for(b, c.canvas_px);
                c.zoom_to(&ctx, target);
            }
            // "Zoom to marker" and the target of a row of the DRC panel move the canvas: the
            // marker centred, at the zoom of the markers at least.
            // "Zoom to" of the hierarchy browser moves the canvas to the box of the hierarchies.
            crate::hier::view::palette(&ctx, &mut c.hier);
            if let Some(b) = c.hier.take_zoom() {
                let target = crate::ctree::view::camera_for(b, c.canvas_px);
                c.zoom_to(&ctx, target);
            }
            if let Some(b) = c.drc.take_zoom() {
                let dbu = crate::drc::view::dbu_of(c);
                let target = crate::drc::tilelayer::camera_for_marker(b, c.canvas_px, dbu);
                c.zoom_to(&ctx, target);
            }
            if c.drc.take_raise() {
                actions.push(menu::Action::ShowPanel(Panel::Drc));
            }
            // A running timer is polled and a waiting request is sent when its time comes:
            // a frame at least every half second until then, and none after.
            if c.timing.needs_wake(c.clock)
                || c.ctree.needs_wake(c.clock)
                || c.drc.needs_wake(c.clock)
                || c.hier.needs_wake(c.clock)
                || c.routemap.needs_wake(c.clock)
            {
                ctx.request_repaint_after(std::time::Duration::from_millis(500));
            }
        }
        if let Some(native) = self.native_menu.as_mut() {
            menu::sync_native(
                native,
                &self.workspace,
                self.brightness,
                menu::Gate {
                    text_editing: ctx.text_edit_focused(),
                    ..Default::default()
                },
            );
            actions.extend(menu::take_native(native, &ctx));
        }
        let text_editing = ctx.text_edit_focused();
        if self.native_menu.is_some() {
            actions.extend(ctx.input_mut(|input| menu::shortcuts(input, text_editing, true)));
        } else {
            actions.extend(ctx.input_mut(|input| menu::canvas_shortcuts(input, text_editing)));
        }
        let tokens = theme::tokens(self.brightness);
        crate::kit::install(&ctx, tokens);
        sync_motion(&ctx, self.model.reduced_motion);
        crate::view_style::install(
            &ctx,
            self.model
                .conn
                .as_ref()
                .map_or(&[], |c| c.catalog.as_slice()),
        );
        let (left_inset, right_inset) = window::bar_insets();
        let app_bar = egui::Panel::top("application-chrome")
            .exact_size(32.0)
            .frame(
                egui::Frame::NONE
                    .fill(tokens.app_bar)
                    .inner_margin(egui::Margin {
                        left: left_inset,
                        right: right_inset,
                        top: 0,
                        bottom: 0,
                    })
                    .stroke(egui::Stroke::new(1.0, tokens.border)),
            )
            .show(ui, |ui| {
                window::empty_area(ui);
                ui.horizontal_centered(|ui| {
                    self.titlebar_icon.paint(ui, &mut self.diagnostics);
                    ui.add_space(6.0);
                    if !self.model.snapshot
                        && icon_button(ui, "house", "Open server", false, &tokens, HOME_BUTTON)
                            .clicked()
                    {
                        actions.push(menu::Action::OpenServer);
                    }
                    actions.extend(menu::show_in_window(
                        ui,
                        &self.workspace,
                        self.brightness,
                        self.native_menu.is_some(),
                    ));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let response = menu_trigger(ui, "Placement", 116.0, &tokens);
                        egui::Popup::menu(&response).show(|ui| {
                            if ui.button("Reset Layout").clicked() {
                                actions.push(menu::Action::ResetLayout);
                                ui.close();
                            }
                            ui.separator();
                            for brightness in Brightness::ALL {
                                if ui
                                    .selectable_label(
                                        self.brightness == brightness,
                                        brightness.label(),
                                    )
                                    .clicked()
                                {
                                    actions.push(menu::Action::SetBrightness(brightness));
                                    ui.close();
                                }
                            }
                        });
                    });
                });
            });
        window::caption_buttons(ui, app_bar.response.rect, self.brightness);
        if self.native_menu.is_some() {
            let title = ui.painter().layout_no_wrap(
                "SiliconCraft".into(),
                egui::FontId::proportional(13.5),
                tokens.text,
            );
            let rect = egui::Rect::from_center_size(app_bar.response.rect.center(), title.size());
            ui.painter().galley(rect.min, title, tokens.text);
        }
        if self.persistence_blocked {
            egui::Panel::top("settings-diagnostic").show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        self.diagnostics
                            .first()
                            .map_or("Saved settings cannot be restored", String::as_str),
                    );
                    if ui.button("Reset Layout").clicked() {
                        actions.push(menu::Action::ResetLayout);
                    }
                });
            });
        }
        let zoom = self.model.conn.as_ref().map_or_else(
            || "-".to_owned(),
            |c| crate::canvas::zoom_text(c.cam.scale, c.fit.scale),
        );
        let coordinates = self
            .model
            .pointer
            .filter(|_| self.model.conn.is_some())
            .map(|[x, y]| format!("x {x:.0} · y {y:.0} DBU"))
            .unwrap_or_default();
        let selection = selection_text(&self.model);
        let mode = connection_text(&self.model);
        let timing_state = self.model.conn.as_ref().map(crate::timing::view::status);
        let cts_state = self.model.conn.as_ref().map(crate::ctree::view::status);
        let drc_state = self.model.conn.as_ref().map(crate::drc::view::status);
        let tiles_state = self
            .model
            .conn
            .as_ref()
            .and_then(crate::layers::view::status);
        let status_chips: Vec<crate::kit::status_bar::StatusChip<'_>> = timing_state
            .iter()
            .map(|state| crate::kit::status_bar::StatusChip {
                name: "Timing",
                state,
            })
            .chain(
                cts_state
                    .iter()
                    .map(|state| crate::kit::status_bar::StatusChip { name: "CTS", state }),
            )
            .chain(
                drc_state
                    .iter()
                    .map(|state| crate::kit::status_bar::StatusChip { name: "DRC", state }),
            )
            .chain(
                tiles_state
                    .iter()
                    .map(|state| crate::kit::status_bar::StatusChip {
                        name: "Tiles",
                        state,
                    }),
            )
            .collect();
        egui::Panel::bottom("status")
            .exact_size(crate::kit::status_bar::HEIGHT)
            .frame(egui::Frame::NONE)
            .show(ui, |ui| {
                let out = crate::kit::status_bar::show(
                    ui,
                    &crate::kit::status_bar::Content {
                        hint: tool_hint(self.model.tool),
                        zoom: &zoom,
                        tool: self.model.tool.label(),
                        mode: &mode,
                        chips: &status_chips,
                        selection: &selection,
                        coordinates: &coordinates,
                    },
                );
                if out.chip_clicked == Some(0) {
                    actions.push(menu::Action::ShowPanel(Panel::TimingPaths));
                } else if out.chip_clicked == Some(1) {
                    actions.push(menu::Action::ShowPanel(Panel::ClockTree));
                } else if out.chip_clicked == Some(2) {
                    actions.push(menu::Action::ShowPanel(Panel::Drc));
                } else if out.chip_clicked == Some(3) {
                    actions.push(menu::Action::ShowPanel(Panel::Layers));
                }
                egui::Popup::menu(&out.zoom).show(|ui| {
                    if ui.button("Fit view").clicked() {
                        actions.push(menu::Action::FitView);
                        ui.close();
                    }
                    ui.checkbox(&mut self.model.reduced_motion, "Reduce motion");
                });
            });
        for action in actions {
            self.dispatch(action, &ctx);
        }
        let fly = self
            .model
            .conn
            .as_ref()
            .map_or_else(crate::netview::FlyMode::default, |c| c.links.mode);
        let toolbar_output = if let Some(position) = self.toolbar.floating_position() {
            #[expect(deprecated, reason = "Area identity must remain stable between frames")]
            let id = egui::Id::new("canvas-tools-floating");
            let size = ctx.memory(|memory| memory.area_rect(id)).map_or(
                egui::vec2(toolbar::width(&self.toolbar) - 6.0, 220.0),
                |rect| egui::vec2(rect.width(), rect.height().min(220.0)),
            );
            let position = toolbar::clamp(position, size, ctx.content_rect());
            egui::Area::new(id)
                .order(egui::Order::Middle)
                .fixed_pos(position)
                .show(&ctx, |ui| {
                    ui.set_width(toolbar::width(&self.toolbar) - 6.0);
                    egui::Frame::NONE
                        .fill(tokens.panel)
                        .stroke(egui::Stroke::new(1.0, tokens.input_border))
                        .shadow(egui::epaint::Shadow {
                            offset: [0, 3],
                            blur: 10,
                            spread: 0,
                            color: egui::Color32::from_black_alpha(90),
                        })
                        .inner_margin(egui::Margin {
                            left: 0,
                            right: 0,
                            top: 0,
                            bottom: 4,
                        })
                        .show(ui, |ui| {
                            toolbar::show(ui, &mut self.toolbar, self.model.tool, fly, &tokens)
                        })
                        .inner
                })
                .inner
        } else {
            egui::Panel::left("toolbar")
                .resizable(false)
                .exact_size(toolbar::width(&self.toolbar))
                .frame(
                    egui::Frame::NONE
                        .fill(tokens.app_bar)
                        .inner_margin(egui::Margin {
                            left: 6,
                            right: 0,
                            top: 6,
                            bottom: 6,
                        }),
                )
                .show(ui, |ui| {
                    egui::Frame::NONE
                        .fill(tokens.panel)
                        .corner_radius(egui::CornerRadius::same(8))
                        .show(ui, |ui| {
                            toolbar::show(ui, &mut self.toolbar, self.model.tool, fly, &tokens)
                        })
                        .inner
                })
                .inner
        };
        self.apply_toolbar(&toolbar_output, &ctx);
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(tokens.app_bar))
            .show(ui, |ui| {
                let output = docking::show_with(
                    ui,
                    &self.workspace,
                    &mut Panels {
                        model: &mut self.model,
                        diagnostics: &self.diagnostics,
                    },
                    self.brightness,
                    self.dock_view,
                );
                self.dock_view.raise = None;
                let mut forwarded = egui::InputState::default();
                forwarded.events = output.forwarded_events;
                for action in menu::shortcuts(&mut forwarded, false, false) {
                    if action == menu::Action::CloseWindow {
                        continue;
                    }
                    self.dispatch(action, &ctx);
                    ctx.request_repaint();
                }
                if let Some(error) = output.error {
                    self.diagnostics.push(format!("Panel layout: {error}"));
                }
                if let Err(error) = self.workspace.apply_actions(output.actions) {
                    self.diagnostics.push(format!("Panel layout: {error}"));
                }
                for event in &output.events {
                    self.on_dock_event(event);
                }
            });
        crate::open::window(&ctx, &mut self.model, &self.repaint);
        window::sync_movable(&ctx, &mut self.titlebar_movable);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        if self.persistence_blocked {
            return;
        }
        match settings::encode(
            self.brightness,
            &self.workspace,
            self.model.view_rulers,
            self.model.reduced_motion,
            &self.model.layer_presets.text(),
        ) {
            Ok(value) => storage.set_string(settings::KEY, value),
            Err(error) => self.diagnostics.push(error),
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn space_held_pans_with_any_tool_and_the_tool_comes_back_on_release() {
        for stored in [
            Tool::Select,
            Tool::Pan,
            Tool::Zoom,
            Tool::Ruler,
            Tool::SelectHierarchy,
        ] {
            assert_eq!(stored.effective(true, false), Tool::Pan, "{stored:?} held");
            assert_eq!(
                stored.effective(false, false),
                stored,
                "{stored:?} released"
            );
            assert_eq!(
                stored.effective(true, true),
                stored,
                "{stored:?} typing a space"
            );
        }
    }

    #[test]
    fn tool_hints_are_key_action_pairs_that_fit_the_hint_slot() {
        for tool in [
            Tool::Select,
            Tool::Pan,
            Tool::Zoom,
            Tool::Ruler,
            Tool::SelectHierarchy,
        ] {
            let hint = tool_hint(tool);
            assert!(hint.chars().count() <= 100, "{tool:?}: {hint}");
            assert!(!hint.contains('.'), "{tool:?}: a sentence, not a pair list");
        }
        assert_eq!(
            tool_hint(Tool::Zoom),
            "Drag: zoom to box · Click: zoom in · Alt+click: zoom out · Esc: cancel"
        );
    }

    use super::*;

    #[test]
    fn the_tool_decides_what_a_click_picks_and_the_hint_follows_it() {
        for tool in [Tool::Select, Tool::Pan, Tool::Zoom, Tool::Ruler] {
            assert!(!tool.picks_hierarchy(), "{tool:?}");
            assert_ne!(tool_hint(tool), crate::hier::PICK_HINT, "{tool:?}");
        }
        assert!(Tool::SelectHierarchy.picks_hierarchy());
        assert_eq!(tool_hint(Tool::SelectHierarchy), crate::hier::PICK_HINT);
        assert_eq!(
            Tool::of_key(sc_craft_adapter::menu::CanvasTool::SelectHierarchy),
            Tool::SelectHierarchy
        );
        assert_eq!(Tool::SelectHierarchy.tooltip(), "Select hierarchy (A)");
        assert_eq!(Tool::Select.tooltip(), "Select (V)");
    }
    use egui::{Event, Key, Modifiers};
    use sc_craft_adapter::docking::Panel;

    #[test]
    fn titlebar_icon_paints_original_png_and_reuses_texture() {
        let ctx = egui::Context::default();
        icons::install(&ctx);
        let icon = TitlebarIcon::default();
        let mut diagnostics = Vec::new();
        let expected = eframe::icon_data::from_png_bytes(include_bytes!(
            "../../../assets/app-icon/siliconcraft-256.png"
        ))
        .unwrap();
        let expected_image = egui::ColorImage::from_rgba_unmultiplied([256, 256], &expected.rgba);
        let mut previous_texture = None;
        for frame in 0..3 {
            let mut mark = egui::Rect::NOTHING;
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                mark = icon.paint(ui, &mut diagnostics);
            });
            assert_eq!(mark.size(), egui::vec2(18.0, 18.0));
            let meshes = ctx.tessellate(output.shapes, output.pixels_per_point);
            let mesh = meshes
                .iter()
                .find_map(|primitive| match &primitive.primitive {
                    egui::epaint::Primitive::Mesh(mesh) if mesh.calc_bounds() == mark => Some(mesh),
                    _ => None,
                })
                .expect("title-bar image mesh in the allocated mark rectangle");
            assert!(
                mesh.vertices
                    .iter()
                    .all(|vertex| vertex.color == egui::Color32::WHITE),
                "title-bar artwork must retain its original colors without tint"
            );
            if frame == 0 {
                let deltas = output
                    .textures_delta
                    .set
                    .get(&mesh.texture_id)
                    .expect("uploaded title-bar texture");
                assert_eq!(deltas.len(), 1);
                let delta = &deltas[0];
                assert_eq!(
                    delta.image.size(),
                    [256, 256],
                    "full square artwork, without Dock margins"
                );
                let egui::ImageData::Color(image) = &delta.image;
                assert_eq!(
                    image.as_ref(),
                    &expected_image,
                    "uploaded pixels must match supplied PNG"
                );
            } else {
                assert_eq!(
                    Some(mesh.texture_id),
                    previous_texture,
                    "reuse cached texture handle"
                );
                assert!(
                    !output
                        .textures_delta
                        .set
                        .iter()
                        .any(|(id, _)| *id == mesh.texture_id),
                    "do not decode/upload the artwork on later frames"
                );
            }
            previous_texture = Some(mesh.texture_id);
            output.textures_delta.clear();
        }
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
    }

    #[test]
    fn titlebar_icon_caches_failure_and_reports_it_once() {
        let ctx = egui::Context::default();
        let icon = TitlebarIcon::default();
        let mut diagnostics = Vec::new();
        for bytes in [
            b"invalid PNG".as_slice(),
            sc_craft_adapter::brand::TITLEBAR_ICON_PNG,
        ] {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                assert_eq!(
                    icon.paint_bytes(ui, &mut diagnostics, bytes).size(),
                    egui::vec2(18.0, 18.0)
                );
            });
            output.textures_delta.clear();
            assert!(
                ctx.tessellate(output.shapes, output.pixels_per_point)
                    .is_empty(),
                "a failed icon must not paint a substitute glyph or retry later bytes"
            );
        }
        let expected_error = eframe::icon_data::from_png_bytes(b"invalid PNG").unwrap_err();
        assert_eq!(
            diagnostics,
            [format!(
                "Title-bar icon could not be loaded: {expected_error}"
            )]
        );
        assert!(icon.texture.get().unwrap().is_err());
    }

    #[test]
    fn native_viewport_uses_supplied_app_icon() {
        let options = native_options().unwrap();
        let icon = options.viewport.icon.expect("supplied app icon");
        #[cfg(target_os = "macos")]
        assert_eq!((icon.width, icon.height), (512, 512));
        #[cfg(not(target_os = "macos"))]
        assert_eq!((icon.width, icon.height), (256, 256));
        assert!(
            icon.rgba
                .as_chunks::<4>()
                .0
                .iter()
                .any(|p| p[1] > p[0].saturating_add(50))
        );
    }

    fn collect_status_text(
        shape: &egui::Shape,
        clip: egui::Rect,
        texts: &mut Vec<(String, egui::Rect)>,
    ) {
        match shape {
            egui::Shape::Text(text) => {
                let bounds = text
                    .galley
                    .rect
                    .translate(text.pos.to_vec2())
                    .intersect(clip);
                if bounds.is_positive() {
                    texts.push((text.galley.job.text.clone(), bounds));
                }
            }
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    collect_status_text(shape, clip, texts);
                }
            }
            _ => {}
        }
    }
    #[test]
    fn status_text_paint_bounds_do_not_overlap_at_small_and_normal_widths() {
        for width in [640.0, 900.0, 1440.0] {
            for pointer in [None] {
                let mut app = Workstation::from_saved(None);
                app.model.pointer = pointer;
                let ctx = egui::Context::default();
                theme::install_fonts(&ctx);
                let mut frame = eframe::Frame::_new_kittest();
                let output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(width, 700.0),
                        )),
                        ..Default::default()
                    },
                    |ui| eframe::App::ui(&mut app, ui, &mut frame),
                );
                let mut texts = Vec::new();
                for shape in &output.shapes {
                    collect_status_text(&shape.shape, shape.clip_rect, &mut texts);
                }
                let texts: Vec<_> = texts
                    .into_iter()
                    .filter(|(_, bounds)| bounds.min.y > 676.0)
                    .collect();
                assert!(
                    texts.iter().any(|(text, _)| text == "Not connected"),
                    "connection label missing at {width}"
                );
                if pointer.is_some() {
                    assert!(
                        texts.iter().any(|(text, _)| text.contains("µm")),
                        "coordinates missing at {width}"
                    );
                }
                for (index, (text, bounds)) in texts.iter().enumerate() {
                    assert!(
                        bounds.min.x >= 0.0 && bounds.max.x <= width,
                        "{text}: {bounds:?}"
                    );
                    for (other, other_bounds) in &texts[index + 1..] {
                        assert!(
                            !bounds.intersects(*other_bounds),
                            "{width}: {text} {bounds:?} overlaps {other} {other_bounds:?}"
                        );
                    }
                }
                output.drop_without_applying_deltas();
            }
        }
    }

    #[test]
    fn fit_shortcut_respects_text_focus_and_forwarded_modifiers() {
        let key = |pressed, modifiers| Event::Key {
            key: Key::F,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers,
        };
        assert!(fit_key(&[key(true, Modifiers::NONE)], false));
        assert!(!fit_key(&[key(true, Modifiers::NONE)], true));
        assert!(!fit_key(&[key(true, Modifiers::COMMAND)], false));
        assert!(!fit_key(&[key(false, Modifiers::NONE)], false));
    }

    #[test]
    fn home_and_tool_icons_follow_source_button_geometry() {
        let home = egui::Rect::from_min_size(egui::pos2(10.0, 20.0), HOME_BUTTON.size);
        let home_icon = centered_icon_rect(home, HOME_BUTTON.icon_size);
        assert_eq!(home_icon.size(), egui::Vec2::splat(12.0));
        assert_eq!(home_icon.center(), home.center());

        assert_eq!(toolbar::width(&toolbar::State::default()), 54.0);
    }

    #[test]
    fn toolbar_toggle_and_redock_follow_source_gestures() {
        let mut state = toolbar::State::default();
        assert_eq!(state.columns(), 1);
        state.toggle_columns();
        assert_eq!(state.columns(), 2);

        state.float_at(egui::pos2(180.0, 140.0));
        assert_eq!(state.floating_position(), Some(egui::pos2(180.0, 140.0)));
        state.finish_drag(egui::pos2(24.0, 200.0), true);
        assert_eq!(state.floating_position(), None);
    }

    #[test]
    fn toolbar_drop_away_from_left_edge_stays_floating() {
        let mut state = toolbar::State::default();
        state.float_at(egui::pos2(180.0, 140.0));
        state.finish_drag(egui::pos2(120.0, 200.0), false);
        assert_eq!(state.floating_position(), Some(egui::pos2(120.0, 200.0)));
    }

    struct MemoryStorage(Option<String>);
    impl eframe::Storage for MemoryStorage {
        fn get_string(&self, _key: &str) -> Option<String> {
            self.0.clone()
        }
        fn set_string(&mut self, _key: &str, value: String) {
            self.0 = Some(value);
        }
        fn remove_string(&mut self, _key: &str) {
            self.0 = None;
        }
        fn flush(&mut self) {}
    }

    #[test]
    fn save_preserves_bad_settings_until_explicit_reset() {
        let mut app = Workstation::from_saved(Some("invalid"));
        let mut storage = MemoryStorage(Some("invalid".into()));
        eframe::App::save(&mut app, &mut storage);
        assert_eq!(storage.0.as_deref(), Some("invalid"));
        app.dispatch(menu::Action::ResetLayout, &egui::Context::default());
        eframe::App::save(&mut app, &mut storage);
        assert!(
            storage
                .0
                .as_deref()
                .is_some_and(|value| settings::decode(value).is_ok())
        );
    }
    #[test]
    fn invalid_saved_state_is_not_overwritten_until_reset() {
        let mut app = Workstation::from_saved(Some("invalid"));
        assert!(app.persistence_blocked);
        assert!(app.diagnostics[0].contains("Saved settings are preserved"));
        app.dispatch(menu::Action::ResetLayout, &egui::Context::default());
        assert!(!app.persistence_blocked);
        assert_eq!(app.diagnostics, Vec::<String>::new());
    }
    #[test]
    fn panel_open_and_theme_change_keep_the_layout() {
        let mut app = Workstation::from_saved(None);
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        app.dispatch(menu::Action::ShowPanel(Panel::Properties), &ctx);
        app.dispatch(menu::Action::SetBrightness(Brightness::Light), &ctx);
        assert!(app.workspace.layout().contains(&Panel::Properties));
        assert_eq!(app.brightness, Brightness::Light);
    }

    #[test]
    fn open_actions_show_the_open_window_and_fit_marks_the_canvas() {
        let mut app = Workstation::from_saved(None);
        let ctx = egui::Context::default();
        assert!(!app.model.dialog);
        app.dispatch(menu::Action::OpenServer, &ctx);
        assert!(app.model.dialog);
        app.model.dialog = false;
        app.dispatch(menu::Action::OpenCheckpoint, &ctx);
        assert!(app.model.dialog);
        assert!(!app.model.fit_pending);
        app.dispatch(menu::Action::FitView, &ctx);
        assert!(app.model.fit_pending);
    }

    #[test]
    fn saved_medium_dark_controls_widgets_under_light_system_theme() -> Result<(), String> {
        let saved = settings::encode(
            Brightness::MediumDark,
            &Workspace::default(),
            false,
            false,
            "",
        )?;
        let app = Workstation::from_saved(Some(&saved));
        assert_eq!(app.brightness, Brightness::MediumDark);
        let ctx = egui::Context::default();
        theme::apply(&ctx, app.brightness);
        let mut output = ctx.run_ui(
            egui::RawInput {
                system_theme: Some(egui::Theme::Light),
                ..Default::default()
            },
            |ui| {
                let _ = ui.button("Saved theme");
            },
        );
        output.textures_delta.clear();
        assert_eq!(ctx.theme(), egui::Theme::Dark);
        assert_eq!(
            ctx.style_of(ctx.theme()).visuals.widgets.inactive.bg_fill,
            theme::tokens(Brightness::MediumDark).button
        );
        Ok(())
    }

    #[test]
    fn dock_chrome_events_change_view_without_changing_layout() {
        let mut app = Workstation::from_saved(None);
        let before = app.workspace.to_json().unwrap();
        app.on_dock_event(&DockEvent::ToggleMaximize {
            panel: Panel::TimingPaths,
        });
        assert_eq!(app.dock_view.maximized, Some(Panel::TimingPaths));
        app.on_dock_event(&DockEvent::ToggleMaximize {
            panel: Panel::TimingPaths,
        });
        assert_eq!(app.dock_view.maximized, None);
        assert!(app.dock_view.auto_collapse);
        app.on_dock_event(&DockEvent::ToggleAutoCollapse);
        assert!(!app.dock_view.auto_collapse);
        app.on_dock_event(&DockEvent::FlyoutChanged {
            panel: Some(Panel::PathInspector),
        });
        assert_eq!(app.open_flyout, Some(Panel::PathInspector));
        assert_eq!(app.workspace.to_json().unwrap(), before);
    }

    #[test]
    fn the_flyline_button_changes_the_overlay_and_not_the_panels() {
        use sc_server::testing::{options, run_dir, start, write_checkpoint};
        let dir = tempfile::tempdir().unwrap();
        let ck = write_checkpoint(dir.path());
        let run = run_dir(dir.path(), "run");
        let running = start(&options(&ck, &run));
        let repaint: std::sync::Arc<dyn Fn() + Send + Sync> = std::sync::Arc::new(|| {});
        let session =
            crate::session::Session::open_socket(&running.sock, std::sync::Arc::clone(&repaint))
                .unwrap();
        let mut app = Workstation::from_saved(None);
        app.model.conn = Some(crate::model::Connected::new(session, repaint));
        app.on_dock_event(&DockEvent::FlyoutChanged {
            panel: Some(Panel::PathInspector),
        });
        let ctx = egui::Context::default();
        let layout = app.workspace.to_json().unwrap();
        let before = app.model.conn.as_ref().unwrap().links.mode;
        let out = toolbar::Output {
            fly: true,
            ..toolbar::Output::default()
        };
        app.apply_toolbar(&out, &ctx);
        let after = app.model.conn.as_ref().unwrap().links.mode;
        assert_eq!(after, before.next());
        assert_ne!(after, before);
        // The panels did not move: layout, the open flyout, the raised panel, the maximised one.
        assert_eq!(app.workspace.to_json().unwrap(), layout);
        assert_eq!(app.open_flyout, Some(Panel::PathInspector));
        assert_eq!(app.dock_view.raise, None);
        assert_eq!(app.dock_view.maximized, None);
        // And again: back to the first mode.
        app.apply_toolbar(&out, &ctx);
        assert_eq!(app.model.conn.as_ref().unwrap().links.mode, before);
    }

    #[test]
    fn review_request_raises_the_existing_panel() {
        let mut app = Workstation::from_saved(None);
        let ctx = egui::Context::default();
        app.review_panel(Panel::PathInspector, &ctx);
        assert!(app.workspace.layout().contains(&Panel::PathInspector));
        assert_eq!(app.dock_view.raise, Some(Panel::PathInspector));
    }
}
