//! Capture the actual native wgpu window with fresh, non-persistent UI state.
use craft_ui::capture::CaptureSlot;
use sc_craft_adapter::{docking::Panel, theme::Brightness};
use std::{
    fs::File,
    io::BufWriter,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

#[derive(serde::Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum Input {
    Text {
        frame: usize,
        text: String,
    },
    Move {
        frame: usize,
        x: f32,
        y: f32,
    },
    Press {
        frame: usize,
        x: f32,
        y: f32,
    },
    Release {
        frame: usize,
        x: f32,
        y: f32,
    },
    Scroll {
        frame: usize,
        x: f32,
        y: f32,
        delta_y: f32,
    },
}
impl Input {
    fn frame(&self) -> usize {
        match self {
            Self::Text { frame, .. }
            | Self::Move { frame, .. }
            | Self::Press { frame, .. }
            | Self::Release { frame, .. }
            | Self::Scroll { frame, .. } => *frame,
        }
    }
    fn position(&self) -> egui::Pos2 {
        match *self {
            Self::Text { .. } => egui::Pos2::ZERO,
            Self::Move { x, y, .. }
            | Self::Press { x, y, .. }
            | Self::Release { x, y, .. }
            | Self::Scroll { x, y, .. } => egui::pos2(x, y),
        }
    }
    fn event(&self) -> egui::Event {
        match self {
            Self::Text { text, .. } => egui::Event::Text(text.clone()),
            Self::Move { .. } => egui::Event::PointerMoved(self.position()),
            Self::Scroll { delta_y, .. } => egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                delta: egui::vec2(0.0, *delta_y),
                modifiers: egui::Modifiers::NONE,
            },
            _ => egui::Event::PointerButton {
                pos: self.position(),
                button: egui::PointerButton::Primary,
                pressed: matches!(self, Self::Press { .. }),
                modifiers: egui::Modifiers::NONE,
            },
        }
    }
}

type Outcome = Arc<Mutex<Option<Result<(), String>>>>;

struct Review {
    app: sc_ui::Workstation,
    path: PathBuf,
    panel: Option<Panel>,
    brightness: Option<Brightness>,
    system_theme: Option<egui::Theme>,
    frames: usize,
    inputs: Vec<Input>,
    started: Instant,
    capture: Option<CaptureSlot>,
    outcome: Outcome,
}

fn save(path: &std::path::Path, image: &egui::ColorImage) -> Result<(), String> {
    let width = u32::try_from(image.size[0]).map_err(|e| e.to_string())?;
    let height = u32::try_from(image.size[1]).map_err(|e| e.to_string())?;
    let file = File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut encoder = png::Encoder::new(BufWriter::new(file), width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
    let pixels: Vec<u8> = image
        .pixels
        .iter()
        .flat_map(egui::Color32::to_srgba_unmultiplied)
        .collect();
    writer
        .write_image_data(&pixels)
        .map_err(|e| e.to_string())?;
    writer.finish().map_err(|e| e.to_string())
}

impl eframe::App for Review {
    fn persist_egui_memory(&self) -> bool {
        false
    }
    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        if let Some(theme) = self.system_theme {
            input.system_theme = Some(theme);
        }
        self.app.raw_input_hook(ctx, input);
        for event in self
            .inputs
            .iter()
            .filter(|event| event.frame() == self.frames)
        {
            if !matches!(event, Input::Text { .. }) {
                input
                    .events
                    .push(egui::Event::PointerMoved(event.position()));
            }
            input.events.push(event.event());
        }
        self.frames += 1;
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if self.frames == 2 {
            if let Some(brightness) = self.brightness {
                self.app.review_brightness(brightness, &ctx);
            }
            if let Some(panel) = self.panel {
                self.app.review_panel(panel, &ctx);
            }
        }
        self.app.ui(ui, frame);
        if self.frames >= 20
            && self.started.elapsed() >= Duration::from_millis(1500)
            && self.capture.is_none()
        {
            let hits = craft_ui::docking::DockArea::<Panel>::hit_rects(
                &ctx,
                egui::Id::unique("siliconcraft-workspace"),
            );
            let mut windows = ctx.input(|input| {
                input
                    .raw
                    .viewports
                    .iter()
                    .map(|(id, info)| (format!("{id:?}"), info.title.clone(), info.inner_rect))
                    .collect::<Vec<_>>()
            });
            windows.sort_by(|a, b| a.0.cmp(&b.0));
            let metadata = serde_json::json!({ "viewport": ctx.content_rect(), "docking_hits": hits, "windows": windows });
            let metadata_path = self.path.with_extension("json");
            let metadata_result = File::create(&metadata_path)
                .map_err(|e| e.to_string())
                .and_then(|file| {
                    serde_json::to_writer_pretty(file, &metadata).map_err(|e| e.to_string())
                });
            if let Err(error) = metadata_result {
                if let Ok(mut outcome) = self.outcome.lock() {
                    *outcome = Some(Err(error));
                }
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                return;
            }
            let (slot, callback) = CaptureSlot::new(&ctx, ctx.viewport_id(), 128 * 1024 * 1024);
            self.capture = Some(slot);
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(callback));
        }
        let result = self
            .capture
            .as_ref()
            .and_then(CaptureSlot::take)
            .map(|result| {
                result
                    .map_err(|e| e.to_string())
                    .and_then(|image| save(&self.path, &image))
            });
        let result = result.or_else(|| {
            (self.started.elapsed() > Duration::from_secs(30))
                .then(|| Err("Native screenshot timed out after 30 seconds".into()))
        });
        if let Some(result) = result {
            if let Ok(mut outcome) = self.outcome.lock() {
                *outcome = Some(result);
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        ctx.request_repaint_after(Duration::from_millis(32));
    }
}

fn review_system_theme(name: Option<&String>) -> Result<Option<egui::Theme>, String> {
    match name.map_or("native", String::as_str) {
        "native" => Ok(None),
        "light" => Ok(Some(egui::Theme::Light)),
        "dark" => Ok(Some(egui::Theme::Dark)),
        _ => Err("System theme must be native, light or dark".into()),
    }
}

fn review_settings(path: Option<&String>) -> Result<Option<String>, Box<dyn std::error::Error>> {
    let saved = if let Some(path) = path.filter(|p| !p.is_empty()) {
        if std::fs::metadata(path)?.len() > 256 * 1024 {
            return Err("Review settings exceed 256 KiB".into());
        }
        Some(std::fs::read_to_string(path)?)
    } else {
        None
    };
    Ok(saved)
}

#[expect(
    clippy::disallowed_methods,
    reason = "Wall time bounds the native screenshot deadline; no design data depends on it."
)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if !(4..=8).contains(&args.len()) {
        return Err("Expected OUTPUT.png WIDTH HEIGHT PANEL [INPUT_JSON] [BRIGHTNESS] [SYSTEM_THEME] [SETTINGS_JSON_PATH] (use cargo xtask ui-review)".into());
    }
    let path = PathBuf::from(&args[0]);
    let width: u16 = args[1].parse()?;
    let height: u16 = args[2].parse()?;
    if !(900..=2560).contains(&width) || !(600..=1600).contains(&height) {
        return Err("Review size must be 900..2560 by 600..1600 points".into());
    }
    let panel = if args[3] == "default" {
        None
    } else {
        Some(
            Panel::ALL
                .into_iter()
                .find(|panel| panel.label().eq_ignore_ascii_case(&args[3]))
                .ok_or("Unknown review panel")?,
        )
    };
    let inputs: Vec<Input> = if let Some(json) = args.get(4) {
        if json.len() > 64 * 1024 {
            return Err("Input JSON exceeds 64 KiB".into());
        }
        serde_json::from_str(json)?
    } else {
        Vec::new()
    };
    for input in &inputs {
        if let Input::Scroll { delta_y, .. } = input
            && (!delta_y.is_finite() || delta_y.abs() > 10000.0)
        {
            return Err("Scroll delta must be finite and within 10000 points".into());
        }
        let p = input.position();
        if input.frame() > 18
            || !p.x.is_finite()
            || !p.y.is_finite()
            || p.x < 0.0
            || p.y < 0.0
            || p.x > f32::from(width)
            || p.y > f32::from(height)
        {
            return Err("Review input must be inside the viewport and within frames 0..18".into());
        }
    }
    let brightness = match args.get(5).map_or("default", String::as_str) {
        "default" => None,
        name => Some(
            Brightness::ALL
                .into_iter()
                .find(|b| b.label().eq_ignore_ascii_case(name))
                .ok_or("Unknown brightness label")?,
        ),
    };
    let system_theme = review_system_theme(args.get(6))?;
    let saved = review_settings(args.get(7))?;
    let outcome: Outcome = Arc::new(Mutex::new(None));
    let result = Arc::clone(&outcome);
    let mut options = sc_ui::native_options();
    options.persistence_path = None;
    options.persist_window = false;
    options.viewport = options
        .viewport
        .with_inner_size([f32::from(width), f32::from(height)]);
    eframe::run_native(
        "SiliconCraft Review",
        options,
        Box::new(move |cc| {
            // No saved settings are read or written by the capture wrapper.
            Ok(Box::new(Review {
                app: if let Some(saved) = saved.as_deref() {
                    sc_ui::Workstation::new_for_review_with_settings(cc, saved)
                } else {
                    sc_ui::Workstation::new_for_review(cc)
                },
                path,
                panel,
                brightness,
                system_theme,
                frames: 0,
                inputs,
                started: Instant::now(),
                capture: None,
                outcome,
            }))
        }),
    )?;
    let result = result
        .lock()
        .map_err(|_| "Screenshot completion lock poisoned")?
        .take()
        .ok_or("Window closed before screenshot completed")?;
    result.map_err(Into::into)
}
