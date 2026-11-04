use crate::toolbar;
use crate::{model::Model, panels::Panels, settings};
use sc_craft_adapter::{
    docking::{self, DockEvent, DockView, Panel, Workspace},
    icons, menu,
    theme::{self, Brightness},
    window,
};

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
        let texture = self
            .texture
            .get_or_init(|| match eframe::icon_data::from_png_bytes(bytes) {
                Ok(icon) => Ok(ui.ctx().load_texture(
                    "siliconcraft-titlebar",
                    egui::ColorImage::from_rgba_unmultiplied(
                        [icon.width as usize, icon.height as usize],
                        &icon.rgba,
                    ),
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
/// The three direct canvas gestures exposed by the source-style tool rail.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum Tool {
    #[default]
    Select,
    Pan,
    Zoom,
}

impl Tool {
    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Select => "Select",
            Self::Pan => "Pan",
            Self::Zoom => "Zoom",
        }
    }
    pub(super) const fn icon(self) -> &'static str {
        match self {
            Self::Select => "dc-selection",
            Self::Pan => "hand",
            Self::Zoom => "zoom-in",
        }
    }
}

/// The same native viewport is used by the app and the review capture.
///
/// # Errors
/// Returns the PNG decode error if the committed application icon is invalid.
pub fn native_options() -> Result<eframe::NativeOptions, Box<dyn std::error::Error>> {
    let icon = eframe::icon_data::from_png_bytes(sc_craft_adapter::brand::APP_ICON_PNG)?;
    Ok(eframe::NativeOptions {
        renderer: eframe::Renderer::Wgpu,
        viewport: window::decorate(
            egui::ViewportBuilder::default()
                .with_title("SiliconCraft")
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
fn show_tool_hint(ui: &mut egui::Ui, tool: Tool, tokens: &theme::Tokens) {
    egui::Panel::bottom("hint_bar")
        .exact_size(28.0)
        .frame(
            egui::Frame::NONE
                .fill(tokens.panel)
                .inner_margin(egui::Margin::symmetric(10, 0))
                .stroke(egui::Stroke::new(1.0, tokens.border)),
        )
        .show(ui, |ui| {
            ui.horizontal_centered(|ui| {
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::hover());
                ui.painter()
                    .circle_stroke(rect.center(), 7.0, egui::Stroke::new(1.2, tokens.text));
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    "?",
                    egui::FontId::proportional(11.0),
                    tokens.text,
                );
                ui.add_space(6.0);
                let hint = match tool {
                    Tool::Select => "Click to select an object · Drag to select a region",
                    Tool::Pan => "Drag to pan the layout",
                    Tool::Zoom => "Click to zoom in",
                };
                ui.label(egui::RichText::new(hint).size(12.5).color(tokens.text));
            });
        });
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

fn status_details(ui: &mut egui::Ui, local: &crate::Session) {
    ui.label(&local.status);
    ui.label(if local.is_live() {
        "Mode: live session"
    } else {
        "Mode: checkpoint (read-only)"
    });
    if let crate::LocalMode::Live { command_run } = local.local_mode() {
        ui.label("Work directory (local configuration)");
        ui.add(
            egui::Label::new(command_run.to_string_lossy())
                .selectable(true)
                .wrap(),
        );
    }
    ui.label(format!(
        "Selected lease_per_client={}; refresh_ms={}",
        local.local_limits().lease_per_client,
        local.local_limits().refresh_ms
    ));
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
    local: Option<crate::session::Session>,
    opening: Option<crate::session::Session>,
    workers: crate::SessionWorkers,
    wake: Option<sc_view::client::WakeNotifier>,
    executable: Option<std::path::PathBuf>,
    open_path: String,
    open_live: bool,
    open_work: String,
    open_dialog: bool,
    open_error: Option<String>,
}

impl Workstation {
    #[must_use]
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let saved = cc
            .storage
            .and_then(|storage| storage.get_string(settings::KEY));
        Self::initialize(cc, saved.as_deref())
    }

    #[must_use]
    pub fn new_for_review(cc: &eframe::CreationContext<'_>) -> Self {
        let mut app = Self::initialize(cc, None);
        app.open_sample();
        app
    }

    /// Review saved preferences without persisting any changes.
    #[must_use]
    pub fn new_for_review_with_settings(cc: &eframe::CreationContext<'_>, saved: &str) -> Self {
        let mut app = Self::initialize(cc, Some(saved));
        app.open_sample();
        app
    }

    /// Start with explicit local paths. Process and file work runs on the session worker.
    #[must_use]
    pub fn with_startup(
        cc: &eframe::CreationContext<'_>,
        startup: crate::Startup,
        workers: crate::SessionWorkers,
    ) -> Self {
        let mut app = Self::new(cc);
        app.workers = workers;
        app.executable = startup.executable;
        if let Some(path) = startup.checkpoint {
            let mut options = crate::LocalOpenOptions::checkpoint(path, app.executable.clone());
            if let Some(command_run) = startup.command_run {
                options.mode = crate::LocalMode::Live { command_run };
            }
            app.open_local(options);
        }
        app
    }
    fn open_sample(&mut self) {
        self.opening = None;
        self.local = None;
        self.open_error = None;
        self.model = Model::sample();
    }
    /// Open another checkpoint while retaining the last coherent scene until promotion.
    pub fn open_checkpoint(&mut self, path: std::path::PathBuf) {
        self.open_local(crate::LocalOpenOptions::checkpoint(
            path,
            self.executable.clone(),
        ));
    }
    /// Retain the displayed session until a configured replacement is complete and valid.
    pub fn open_local(&mut self, options: crate::LocalOpenOptions) {
        self.open_error = None;
        self.opening = None;
        match crate::session::Session::open_configured_with_wake(
            options,
            Some(&self.workers),
            self.wake.clone(),
        ) {
            Ok(session) => self.opening = Some(session),
            Err(error) => self.open_error = Some(error),
        }
    }
    /// Fresh local review, without loading or writing saved preferences.
    #[must_use]
    pub fn new_local_for_review(
        cc: &eframe::CreationContext<'_>,
        checkpoint: std::path::PathBuf,
        executable: Option<std::path::PathBuf>,
        workers: crate::SessionWorkers,
    ) -> Self {
        Self::new_configured_for_review(
            cc,
            crate::LocalOpenOptions::checkpoint(checkpoint, executable),
            workers,
        )
    }
    /// Fresh configured local review without saved preferences.
    #[must_use]
    pub fn new_configured_for_review(
        cc: &eframe::CreationContext<'_>,
        options: crate::LocalOpenOptions,
        workers: crate::SessionWorkers,
    ) -> Self {
        Self::new_configured_for_review_with_settings(cc, options, workers, None)
    }
    /// Review a local source with explicitly supplied settings, without writing them.
    #[must_use]
    pub fn new_configured_for_review_with_settings(
        cc: &eframe::CreationContext<'_>,
        options: crate::LocalOpenOptions,
        workers: crate::SessionWorkers,
        saved: Option<&str>,
    ) -> Self {
        let mut app = Self::initialize(cc, saved);
        app.workers = workers;
        app.executable.clone_from(&options.executable);
        app.open_local(options);
        app
    }
    /// Inspect the actual connected session for maintained native acceptance.
    pub fn local_for_review(&mut self) -> Option<&mut crate::Session> {
        self.local.as_mut()
    }
    /// An open failure is actionable for both the native status and review helper.
    #[must_use]
    pub fn local_error(&self) -> Option<&str> {
        self.open_error.as_deref()
    }
    /// Fresh empty native surface for acceptance of startup state.
    #[must_use]
    pub fn new_empty_for_review(cc: &eframe::CreationContext<'_>) -> Self {
        Self::initialize(cc, None)
    }
    /// Show the actual opener with required live fields for maintained native review.
    pub fn review_open_dialog(&mut self, checkpoint: String, work: String) {
        self.open_path = checkpoint;
        self.open_work = work;
        self.open_live = true;
        self.open_dialog = true;
    }
    fn poll_local(&mut self, screen: egui::Rect) {
        if let Some(local) = &mut self.local {
            local.poll();
        }
        if let Some(opening) = &mut self.opening
            && opening.begin_stable_opening(screen).is_ok()
        {
            opening.poll();
            opening.prepare_console();
            opening.attach_console(&self.workers);
        }
        if self
            .opening
            .as_ref()
            .is_some_and(crate::session::Session::ready)
        {
            self.local = self.opening.take();
            self.model = Model::default();
        } else if self.opening.as_ref().is_some_and(|s| s.disconnected) {
            self.open_error = self.opening.take().map(|s| s.status);
            if let Some(error) = &self.open_error {
                self.diagnostics.push(error.clone());
            }
        }
        if let Some(local) = &mut self.local {
            local.attach_console(&self.workers);
        }
    }

    fn initialize(cc: &eframe::CreationContext<'_>, saved: Option<&str>) -> Self {
        theme::install_fonts(&cc.egui_ctx);
        icons::install(&cc.egui_ctx);
        let mut app = Self::from_saved(saved);
        let context = cc.egui_ctx.clone();
        app.wake = Some(std::sync::Arc::new(move || context.request_repaint()));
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
            local: None,
            opening: None,
            workers: crate::SessionWorkers::default(),
            wake: None,
            executable: None,
            open_path: String::new(),
            open_live: false,
            open_work: String::new(),
            open_dialog: false,
            open_error: None,
        };
        if let Some(text) = saved {
            match settings::decode(text) {
                Ok((brightness, workspace)) => {
                    app.brightness = brightness;
                    app.workspace = workspace;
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
            menu::Action::OpenCheckpoint => self.open_dialog = true,
            menu::Action::OpenSample => self.open_sample(),
            menu::Action::CloseWindow | menu::Action::Quit => {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            menu::Action::FitView => {
                if let Some(local) = &mut self.local {
                    local.fit_design();
                } else if self.model.sample {
                    self.model.fit_pending = true;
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

    /// Current native toolbar tool, read without changing interaction state.
    #[must_use]
    pub fn review_tool(&self) -> &'static str {
        self.model.tool.label()
    }

    /// Apply a built-in Craft palette in a screenshot review.
    pub fn review_brightness(&mut self, brightness: Brightness, ctx: &egui::Context) {
        self.dispatch(menu::Action::SetBrightness(brightness), ctx);
        ctx.request_repaint();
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
    #[expect(
        clippy::disallowed_methods,
        reason = "repaint deadlines are UI scheduling state"
    )]
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll_local(ui.available_rect_before_wrap());
        if self.local.is_some() || self.opening.is_some() {
            let now = std::time::Instant::now();
            let deadline = self
                .local
                .iter()
                .chain(self.opening.iter())
                .filter_map(|session| session.next_repaint_deadline(now))
                .min();
            if let Some(when) = deadline {
                ctx.request_repaint_after(when.saturating_duration_since(now));
            }
        }
        if self.open_dialog {
            let mut open = true;
            let mut chosen = None;
            egui::Window::new("Open checkpoint").collapsible(false).resizable(true).default_width(550.0).open(&mut open).show(&ctx,|ui| {
                ui.label("Checkpoint path");
                let response = ui.add_sized([ui.available_width(),28.0],egui::TextEdit::singleline(&mut self.open_path).hint_text("/path/to/design.sckpt"));
                let mut enter = response.lost_focus() && ui.input(|i|i.key_pressed(egui::Key::Enter));
                ui.checkbox(&mut self.open_live, "Live session");
                if self.open_live {
                    ui.label("Work directory");
                    let response = ui.add_sized([ui.available_width(),28.0],egui::TextEdit::singleline(&mut self.open_work).hint_text("/path/to/new-work-directory"));
                    enter |= response.lost_focus() && ui.input(|i|i.key_pressed(egui::Key::Enter));
                    ui.weak("Choose a new directory. Accepted work remains here after closing.");
                    if self.open_work.is_empty() { ui.label("A Work directory is required for a live session."); }
                }
                ui.weak("Uses the companion sc executable. Library paths resolve from the application's launch directory.");
                let valid = !self.open_path.is_empty() && (!self.open_live || !self.open_work.is_empty());
                if (ui.add_enabled(valid,egui::Button::new("Open")).clicked() || enter) && valid {
                    let mut options = crate::LocalOpenOptions::checkpoint(self.open_path.clone().into(), self.executable.clone());
                    if self.open_live { options.mode = crate::LocalMode::Live { command_run: self.open_work.clone().into() }; }
                    chosen=Some(options);
                }
            });
            self.open_dialog = open;
            if let Some(options) = chosen {
                self.open_dialog = false;
                self.open_local(options);
            }
        }
        let mut actions = Vec::new();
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
        }
        let tokens = theme::tokens(self.brightness);
        crate::view_style::install(
            &ctx,
            self.local
                .as_ref()
                .and_then(|session| {
                    session.scene.as_ref().or_else(|| {
                        session
                            .cover
                            .as_ref()?
                            .regions()
                            .first()
                            .map(|region| &region.scene)
                    })
                })
                .map_or(&[][..], |scene| {
                    scene.metadata().data.technology_layers.as_slice()
                }),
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
                    if icon_button(ui, "house", "Open sample", false, &tokens, HOME_BUTTON)
                        .clicked()
                    {
                        actions.push(menu::Action::OpenSample);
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
        egui::Panel::bottom("status")
            .exact_size(24.0)
            .frame(
                egui::Frame::NONE
                    .fill(tokens.panel)
                    .inner_margin(egui::Margin::symmetric(8, 1))
                    .stroke(egui::Stroke::new(1.0, tokens.border)),
            )
            .show(ui, |ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let coordinates = if let Some(local) = &self.local {
                        local
                            .pointer
                            .map(|[x, y]| format!("x {x:.0} DBU · y {y:.0} DBU"))
                    } else {
                        self.model
                            .pointer
                            .filter(|_| self.model.sample)
                            .map(|[x, y]| format!("x {x:.3} µm · y {y:.3} µm"))
                    };
                    if let Some(coordinates) = coordinates {
                        let width = ui
                            .painter()
                            .layout_no_wrap(
                                coordinates.clone(),
                                egui::TextStyle::Monospace.resolve(ui.style()),
                                tokens.text,
                            )
                            .size()
                            .x
                            .min(ui.available_width() * 0.45);
                        ui.add_sized(
                            [width, 18.0],
                            egui::Label::new(egui::RichText::new(&coordinates).monospace())
                                .truncate(),
                        )
                        .on_hover_text(coordinates);
                    }
                    if let Some(local) = &self.local {
                        ui.label(format!("{} selected", local.inspection.selected.len()))
                            .on_hover_ui(|ui| {
                                status_details(ui, local);
                                crate::panels::connected::observations::diagnostics(
                                    ui,
                                    &local.events,
                                );
                            });
                    }
                    ui.allocate_ui_with_layout(
                        ui.available_size(),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.set_clip_rect(ui.clip_rect().intersect(ui.max_rect()));
                            let response = menu_trigger(
                                ui,
                                &format!(
                                    "{:.2}%",
                                    self.local
                                        .as_ref()
                                        .map_or(self.model.viewport.scale(), |s| s
                                            .viewport
                                            .scale())
                                        * 100.0
                                ),
                                88.0,
                                &tokens,
                            );
                            egui::Popup::menu(&response).show(|ui| {
                                if ui.button("Fit view").clicked() {
                                    actions.push(menu::Action::FitView);
                                    ui.close();
                                }
                            });
                            ui.separator();
                            ui.weak(self.model.tool.label());
                            ui.separator();
                            if let Some(opening) = &self.opening {
                                ui.weak(&opening.status);
                            } else if let Some(error) = &self.open_error {
                                ui.add(
                                    egui::Label::new("Open failed · see Diagnostics").truncate(),
                                )
                                .on_hover_text(error);
                            } else if let Some(local) = &mut self.local {
                                if local.is_live() {
                                    let mut continuous = local.continuous_update();
                                    let label = if ui.available_width() >= 250.0 {
                                        "Continuous update"
                                    } else {
                                        "Update"
                                    };
                                    if ui
                                        .checkbox(&mut continuous, label)
                                        .on_hover_text("Continuous update")
                                        .changed()
                                    {
                                        local.set_continuous_update(continuous);
                                    }
                                }
                                let available =
                                    (ui.available_width() - ui.spacing().item_spacing.x).max(0.0);
                                let width = available * 0.4;
                                if width >= 16.0 {
                                    ui.add_sized(
                                        [width, 18.0],
                                        egui::Label::new(&local.status)
                                            .truncate()
                                            .show_tooltip_when_elided(false),
                                    )
                                    .on_hover_ui(|ui| {
                                        status_details(ui, local);
                                    });
                                    crate::panels::connected::observations::status(
                                        ui,
                                        &local.events,
                                        available * 0.6,
                                    );
                                }
                            } else if self.model.sample {
                                ui.weak("Sample fixture");
                            } else {
                                ui.weak("No checkpoint open · File > Open checkpoint");
                            }
                            if self.local.is_none()
                                && self.model.sample
                                && self.model.selected_many.len() > 1
                            {
                                ui.label(format!(
                                    "{} objects selected",
                                    self.model.selected_many.len()
                                ));
                            } else if self.local.is_none()
                                && self.model.sample
                                && let Some(name) = self
                                    .model
                                    .selected
                                    .and_then(|id| self.model.fixture.object(id))
                                    .map(|object| object.name.as_str())
                            {
                                ui.label(name);
                            }
                        },
                    );
                });
            });
        show_tool_hint(ui, self.model.tool, &tokens);
        for action in actions {
            self.dispatch(action, &ctx);
        }
        self.model.canvas_occlusion_width = if self.open_flyout.is_some() {
            640.0
        } else {
            0.0
        };
        let toolbar_output = if let Some(position) = self.toolbar.floating_position() {
            #[expect(deprecated, reason = "Area identity must remain stable between frames")]
            let id = egui::Id::new("canvas-tools-floating");
            let size = ctx.memory(|memory| memory.area_rect(id)).map_or(
                egui::vec2(toolbar::width(&self.toolbar) - 6.0, 160.0),
                |rect| egui::vec2(rect.width(), rect.height().min(160.0)),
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
                            toolbar::show(ui, &mut self.toolbar, self.model.tool, &tokens)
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
                            toolbar::show(ui, &mut self.toolbar, self.model.tool, &tokens)
                        })
                        .inner
                })
                .inner
        };
        if let Some(tool) = toolbar_output.selected {
            self.model.tool = tool;
        }
        if toolbar_output.fit {
            self.dispatch(menu::Action::FitView, &ctx);
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(tokens.app_bar))
            .show(ui, |ui| {
                let output = docking::show_with(
                    ui,
                    &self.workspace,
                    &mut Panels {
                        model: &mut self.model,
                        diagnostics: &self.diagnostics,
                        local: self.local.as_mut(),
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
        window::sync_movable(&ctx, &mut self.titlebar_movable);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        if self.persistence_blocked {
            return;
        }
        match settings::encode(self.brightness, &self.workspace) {
            Ok(value) => storage.set_string(settings::KEY, value),
            Err(error) => self.diagnostics.push(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
            for live in [false, true] {
                for pointer in [None, Some([-2_147_483_648.0, 2_147_483_647.0])] {
                    let mut app = Workstation::from_saved(None);
                    let mut session = if live {
                        crate::session::test_support::live_status_session()
                    } else {
                        crate::session::test_support::connected_session()
                    };
                    session.pointer = pointer;
                    session.status = "Connected checkpoint with a long geometry availability message and source details".into();
                    session.inspection.selected = vec![
                        sc_view::ObjectRef {
                            key: crate::session::test_support::key(),
                            object: sc_view::ObjectId {
                                kind: sc_view::ObjectKind::Instance,
                                raw: 0
                            }
                        };
                        10000
                    ];
                    app.local = Some(session);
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
                        texts.iter().any(|(text, _)| text == "10000 selected"),
                        "selection missing at {width}"
                    );
                    if width >= 900.0 {
                        assert!(
                            texts
                                .iter()
                                .any(|(text, _)| text == &app.local.as_ref().unwrap().status),
                            "status missing at {width}"
                        );
                        assert!(
                            texts
                                .iter()
                                .any(|(text, _)| text == "Waiting for session observations…"),
                            "activity missing at {width}"
                        );
                    }
                    if live {
                        assert!(
                            texts
                                .iter()
                                .any(|(text, _)| text == "Continuous update" || text == "Update"),
                            "update control missing at {width}"
                        );
                    }
                    if pointer.is_some() {
                        assert!(
                            texts.iter().any(|(text, _)| text.contains("DBU")),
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
    fn panel_open_and_theme_change_keep_selection() -> Result<(), String> {
        let mut app = Workstation::from_saved(None);
        app.open_sample();
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        app.model.select(Some(sc_render::ObjectId(4)))?;
        app.dispatch(menu::Action::ShowPanel(Panel::Properties), &ctx);
        app.dispatch(menu::Action::SetBrightness(Brightness::Light), &ctx);
        assert_eq!(app.model.selected, Some(sc_render::ObjectId(4)));
        assert!(app.workspace.layout().contains(&Panel::Properties));
        assert_eq!(app.brightness, Brightness::Light);
        Ok(())
    }

    #[test]
    fn saved_medium_dark_controls_widgets_under_light_system_theme() -> Result<(), String> {
        let saved = settings::encode(Brightness::MediumDark, &Workspace::default())?;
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
    fn dock_chrome_events_change_session_view_without_changing_layout() {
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
    fn review_request_raises_the_existing_iconic_panel() {
        let mut app = Workstation::from_saved(None);
        let ctx = egui::Context::default();
        app.review_panel(Panel::PathInspector, &ctx);
        assert!(app.workspace.layout().contains(&Panel::PathInspector));
        assert_eq!(app.dock_view.raise, Some(Panel::PathInspector));
    }
}
