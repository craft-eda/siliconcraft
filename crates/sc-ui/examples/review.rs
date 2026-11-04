//! Capture the actual native wgpu window with explicit, non-persistent UI state.
use craft_ui::capture::CaptureSlot;
use sc_craft_adapter::{docking::Panel, theme::Brightness};
use std::{
    fs::File,
    io::BufWriter,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
#[path = "review/click.rs"]
mod click;
#[path = "review/console.rs"]
mod console;
#[path = "review/coverage.rs"]
mod coverage;
#[path = "review/live.rs"]
mod live;
#[path = "review/measure.rs"]
mod measure;
#[path = "review/pixels.rs"]
mod pixels;
#[path = "review/probe.rs"]
mod probe;
#[path = "review/source.rs"]
mod source;
#[path = "review/styles.rs"]
mod styles;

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

fn ordinary_capture_ready(inputs: &[Input], input_frame: usize, viewport_settled: bool) -> bool {
    inputs
        .iter()
        .map(Input::frame)
        .max()
        .is_none_or(|last| input_frame > last && viewport_settled)
}

type Outcome = Arc<Mutex<Option<Result<(), String>>>>;
type ServiceCompletion = Arc<Mutex<Option<sc_ui::LocalExitObserver>>>;
fn review_outcome(outcome: &Outcome) -> Result<(), String> {
    outcome
        .lock()
        .map_err(|_| "Screenshot completion lock poisoned".to_owned())?
        .take()
        .ok_or_else(|| "Window closed before screenshot completed".to_owned())?
}
fn completion_evidence(is_live: bool, driver: Option<serde_json::Value>) -> serde_json::Value {
    let mut evidence = driver.unwrap_or_else(|| serde_json::json!({}));
    evidence["mode"] = serde_json::json!(if is_live {
        "live"
    } else {
        "checkpoint_read_only"
    });
    evidence
}
enum CaptureProbe {
    Click(Box<click::ClickProbe>),
    Console(console::ConsoleProbe),
    Maintained(probe::LocalProbe),
    Source(source::SourceProbe),
    Live(Box<live::LiveProbe>),
}
impl CaptureProbe {
    fn poll(
        &mut self,
        app: &mut sc_ui::Workstation,
        ctx: &egui::Context,
        elapsed_ns: u128,
    ) -> Result<Option<serde_json::Value>, String> {
        match self {
            Self::Click(probe) => probe.poll(app, ctx, elapsed_ns),
            Self::Console(probe) => probe.poll(app, ctx),
            Self::Maintained(probe) => probe.poll(app),
            Self::Source(probe) => probe.poll(app),
            Self::Live(probe) => probe.poll(app),
        }
    }
    fn input(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        match self {
            Self::Click(probe) => probe.input(ctx, input),
            Self::Console(probe) => probe.input(input),
            _ => {}
        }
    }
    fn failure_metadata(&self, ctx: &egui::Context) -> serde_json::Value {
        match self {
            Self::Click(probe) => probe.failure_metadata(),
            Self::Console(probe) => probe.failure_metadata(ctx),
            _ => serde_json::Value::Null,
        }
    }
}

struct Review {
    app: sc_ui::Workstation,
    path: PathBuf,
    panel: Option<Panel>,
    style_preview: bool,
    brightness: Option<Brightness>,
    system_theme: Option<egui::Theme>,
    frames: usize,
    inputs: Vec<Input>,
    started: Instant,
    capture: Option<CaptureSlot>,
    outcome: Outcome,
    local: bool,
    probe: Option<CaptureProbe>,
    input_frame: usize,
    ready_frames: usize,
    outline_check: Option<pixels::OutlineCheck>,
    capture_metadata: Option<serde_json::Value>,
    service_completion: ServiceCompletion,
    measurement: Option<measure::Measurement>,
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

fn inspect_paint(
    shape: &egui::Shape,
    colors: &mut std::collections::BTreeMap<String, usize>,
    labels: &mut Vec<String>,
) {
    match shape {
        egui::Shape::Rect(rect) if rect.stroke.width > 0.0 => {
            *colors
                .entry(format!("{:?}", rect.stroke.color.to_array()))
                .or_default() += 1;
        }
        egui::Shape::Text(text) if ["b0", "f0"].contains(&text.galley.job.text.as_str()) => {
            labels.push(text.galley.job.text.clone());
        }
        egui::Shape::Vec(shapes) => {
            for shape in shapes {
                inspect_paint(shape, colors, labels);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod image_tests {
    use super::*;
    #[test]
    fn completion_evidence_reports_actual_mode_and_preserves_driver_fields() {
        assert_eq!(
            completion_evidence(false, None),
            serde_json::json!({"mode":"checkpoint_read_only"})
        );
        assert_eq!(
            completion_evidence(true, None),
            serde_json::json!({"mode":"live"})
        );
        let driver = serde_json::json!({
            "initial_key":{"epoch":7},
            "proxy_joined":true,
            "terminals":[{"command":"db.stats"}],
        });
        let mut expected = driver.clone();
        expected["mode"] = serde_json::json!("live");
        assert_eq!(completion_evidence(true, Some(driver)), expected);
    }
    #[test]
    fn scripted_capture_waits_for_last_input_and_settled_viewport() {
        let inputs: Vec<Input> = serde_json::from_str(
            r#"[{"type":"scroll","frame":0,"x":633.9408,"y":304.2686,"delta_y":1700},{"type":"press","frame":16,"x":633.9408,"y":304.2686},{"type":"release","frame":17,"x":633.9408,"y":304.2686}]"#,
        )
        .unwrap();
        assert!(ordinary_capture_ready(&[], 0, false));
        assert!(ordinary_capture_ready(&[], 0, true));
        for dispatched in [0, 1, 16, 17] {
            assert!(
                !ordinary_capture_ready(&inputs, dispatched, true),
                "capture accepted an undispatched frame17 release at input_frame={dispatched}"
            );
        }
        assert!(
            !ordinary_capture_ready(&inputs, 18, false),
            "capture accepted the magnified overview while the zoom tile was unsettled"
        );
        assert!(ordinary_capture_ready(&inputs, 18, true));
        assert!(ordinary_capture_ready(&inputs, 60, true));
    }
    #[test]
    fn native_review_dispatch_accepts_click_slot_and_preserves_legacy_arguments() {
        let mut args = vec![
            "capture.png",
            "900",
            "600",
            "default",
            "[]",
            "default",
            "native",
            "",
            "source.sckpt",
            "matching-sc",
            "verify",
            "",
            "",
            "",
            "",
            "",
            "ready",
            "",
            "",
            "verify-click",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>();
        assert_eq!(
            review_argument_count(&args),
            Ok(()),
            "xtask click dispatch was rejected before options were parsed"
        );
        assert_eq!(
            review_click_mode(&args, true),
            Ok(Some(click::ClickMode::CloseUp))
        );
        for count in 4..=19 {
            assert_eq!(review_argument_count(&args[..count]), Ok(()));
            assert_eq!(review_click_mode(&args[..count], true), Ok(None));
        }
        let mut unknown = args.clone();
        unknown[CLICK_ARGUMENT] = String::new();
        assert_eq!(
            review_argument_count(&unknown),
            Err("The twentieth review argument must be verify-click or verify-click-zoom")
        );
        assert!(
            review_click_mode(&args, false)
                .unwrap_err()
                .contains("no other input")
        );
        for (index, value) in [
            (8, ""),
            (9, ""),
            (10, ""),
            (10, "net"),
            (13, "live"),
            (14, "work"),
            (15, "verify-live"),
            (17, "verify-console"),
            (18, "query"),
        ] {
            let mut incompatible = args.clone();
            incompatible[index] = value.into();
            assert!(
                review_click_mode(&incompatible, true)
                    .unwrap_err()
                    .contains("Click review requires"),
                "accepted incompatible slot {index}"
            );
        }
        let mut expectations = args.clone();
        expectations[10] = String::new();
        expectations[12] = "source.json".into();
        assert_eq!(
            review_click_mode(&expectations, true),
            Ok(Some(click::ClickMode::CloseUp))
        );
        let mut zoom = expectations.clone();
        zoom[CLICK_ARGUMENT] = "verify-click-zoom".into();
        assert_eq!(review_argument_count(&zoom), Ok(()));
        assert_eq!(
            review_click_mode(&zoom, true),
            Ok(Some(click::ClickMode::Zoom))
        );
        zoom[12] = String::new();
        assert!(review_click_mode(&zoom, true).is_err());
        args.push("unexpected".into());
        assert!(review_argument_count(&args).is_err());
    }
    #[test]
    fn native_review_readonly_refusal_rejects_live_source() {
        assert_eq!(
            review_console_source_mode(true, "readonly-refusal"),
            Err("Console readonly-refusal review requires a read-only checkpoint session")
        );
        for (live, state) in [
            (false, "readonly-refusal"),
            (true, "busy"),
            (true, "paused"),
        ] {
            assert_eq!(review_console_source_mode(live, state), Ok(()));
        }
    }
    #[test]
    fn native_review_observations_require_owned_live_source() {
        for state in ["observations", "observations-gap"] {
            assert!(review_console_source_mode(false, state).is_err());
            assert_eq!(review_console_source_mode(true, state), Ok(()));
        }
    }
    #[test]
    fn native_review_capture_error_is_returned_before_metadata_is_read() {
        let outcome = Arc::new(Mutex::new(Some(Err("actual probe failure".to_owned()))));
        assert_eq!(
            review_outcome(&outcome),
            Err("actual probe failure".to_owned())
        );
        assert_eq!(
            review_outcome(&outcome),
            Err("Window closed before screenshot completed".to_owned())
        );
    }
    #[test]
    fn png_save_preserves_opaque_native_outline_pixels() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("outlines.png");
        let image = egui::ColorImage::new(
            [2, 1],
            vec![
                egui::Color32::from_gray(128),
                egui::Color32::from_rgb(240, 106, 82),
            ],
        );
        save(&path, &image).unwrap();
        let decoder = png::Decoder::new(std::io::BufReader::new(File::open(path).unwrap()));
        let mut reader = decoder.read_info().unwrap();
        let mut bytes = [0; 8];
        let info = reader.next_frame(&mut bytes).unwrap();
        assert_eq!(
            &bytes[..info.buffer_size()],
            &[128, 128, 128, 255, 240, 106, 82, 255]
        );
    }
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
        if let Some(measurement) = &mut self.measurement {
            measurement.input(input);
        }
        if let Some(probe) = &mut self.probe {
            probe.input(ctx, input);
        }
        for event in self.inputs.iter().filter(|event| {
            event.frame() == self.input_frame && (!self.local || self.ready_frames > 0)
        }) {
            if !matches!(event, Input::Text { .. }) {
                input
                    .events
                    .push(egui::Event::PointerMoved(event.position()));
            }
            input.events.push(event.event());
        }
        self.frames += 1;
        if !self.local || self.ready_frames > 0 {
            self.input_frame += 1;
        }
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one ordered native render/readiness/capture boundary"
    )]
    #[allow(
        clippy::disallowed_methods,
        reason = "capture deadline restarts after measurement"
    )]
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if let Some(local) = self.app.local_for_review()
            && let Ok(mut observer) = self.service_completion.lock()
            && observer.is_none()
        {
            *observer = Some(local.local_exit_observer());
        }
        if self.frames == 2 {
            if let Some(brightness) = self.brightness {
                self.app.review_brightness(brightness, &ctx);
            }
            if let Some(panel) = self.panel {
                self.app.review_panel(panel, &ctx);
            }
        }
        if self.style_preview {
            styles::show(ui);
        } else {
            self.app.ui(ui, frame);
        }
        if let Some(measurement) = &mut self.measurement {
            let Ok(raw_input_frames) = u64::try_from(self.frames) else {
                if let Ok(mut outcome) = self.outcome.lock() {
                    *outcome = Some(Err("Native review raw-input frame count exceeds u64".into()));
                }
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                return;
            };
            if !measurement.after_paint(&mut self.app, &ctx, raw_input_frames) {
                if let Some(delay) = measurement.next_repaint_after() {
                    ctx.request_repaint_after(delay);
                }
                return;
            }
            let result = File::create(self.path.with_extension("measurement.json"))
                .map_err(|e| e.to_string())
                .and_then(|file| {
                    serde_json::to_writer_pretty(file, &measurement.report())
                        .map_err(|e| e.to_string())
                });
            if let Err(error) = result {
                if let Ok(mut outcome) = self.outcome.lock() {
                    *outcome = Some(Err(error));
                }
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                return;
            }
            self.measurement = None;
            self.started = Instant::now();
        }
        if let Some(local) = self.app.local_for_review()
            && let Some(error) = coverage::refusal(local)
        {
            let probe = self
                .probe
                .as_ref()
                .map(|probe| probe.failure_metadata(&ctx));
            if let Ok(file) = File::create(self.path.with_extension("failure.json")) {
                let _ = serde_json::to_writer_pretty(
                    file,
                    &serde_json::json!({"error":error,"review_elapsed_ns":self.started.elapsed().as_nanos(),"raw_input_frames":self.frames,"probe":probe,"cover":coverage::evidence(local)}),
                );
            }
            if let Ok(mut outcome) = self.outcome.lock() {
                *outcome = Some(Err(error.into()));
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        let mut source = serde_json::Value::Null;
        let ready = if self.local {
            if self.probe.is_none()
                && let Some(error) = self.app.local_error()
            {
                if let Ok(mut outcome) = self.outcome.lock() {
                    *outcome = Some(Err(error.to_owned()));
                }
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                return;
            }
            if let Some(probe) = &mut self.probe {
                match probe.poll(&mut self.app, &ctx, self.started.elapsed().as_nanos()) {
                    Ok(Some(metadata)) => {
                        source = metadata;
                        true
                    }
                    Ok(None) => false,
                    Err(error) => {
                        if let Some(probe) = &self.probe {
                            let failure = serde_json::json!({"error":error,"review_elapsed_ns":self.started.elapsed().as_nanos(),"raw_input_frames":self.frames,"probe":probe.failure_metadata(&ctx),"viewport":ctx.content_rect()});
                            if let Ok(file) = File::create(self.path.with_extension("failure.json"))
                            {
                                let _ = serde_json::to_writer_pretty(file, &failure);
                            }
                        }
                        if let Ok(mut outcome) = self.outcome.lock() {
                            *outcome = Some(Err(error));
                        }
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        return;
                    }
                }
            } else {
                self.app
                    .local_for_review()
                    .is_some_and(|session| session.ready())
            }
        } else {
            true
        };
        if ready {
            self.ready_frames += 1;
        } else {
            self.ready_frames = 0;
        }
        let transient =
            matches!(&self.probe,Some(CaptureProbe::Console(probe)) if probe.transient());
        if ready
            && (self.probe.is_some()
                || !self.local
                || ordinary_capture_ready(
                    &self.inputs,
                    self.input_frame,
                    self.app
                        .local_for_review()
                        .is_some_and(|session| session.review_view_settled()),
                ))
            && self.ready_frames
                >= if transient {
                    1
                } else if self.inputs.is_empty() {
                    20
                } else {
                    60
                }
            && (transient || self.started.elapsed() >= Duration::from_millis(1500))
            && self.capture.is_none()
        {
            if let Some(local) = self.app.local_for_review() {
                if let Ok(mut observer) = self.service_completion.lock() {
                    *observer = Some(local.local_exit_observer());
                }
                if self.probe.is_some() {
                    self.outline_check = (match &self.probe {
                        Some(CaptureProbe::Click(probe)) => {
                            probe.outline_check(local, ctx.content_rect()).ok()
                        }
                        _ => pixels::OutlineCheck::from_session(local, ctx.content_rect()).ok(),
                    })
                    .map(|check| check.with_style(&sc_render::style_for(&ctx)));
                }
                source["displayed"] = serde_json::json!({"key":coverage::key(local),"selection":local.inspection.selected,"properties":local.inspection.properties.as_deref(),"labels_visible":local.visibility.show(sc_view::request::LayerKind::Labels),"label_records":coverage::records(local).iter().filter(|r|r.layer==sc_view::request::LayerKind::Labels).count()});
                source["displayed"]["net"] = serde_json::json!(local.inspection.net.as_deref());
                source["displayed"]["status"] = serde_json::json!(local.status);
                source["displayed"]["viewport"] = serde_json::json!({"settled":local.review_view_settled(),"scale":local.viewport.scale(),"canvas":local.canvas,"visible_bounds_xywh":local.canvas.map(|canvas|{let bounds=local.viewport.visible_bounds(canvas);[bounds.x,bounds.y,bounds.width,bounds.height]}),"input_frame":self.input_frame,"last_input_frame":self.inputs.iter().map(Input::frame).max(),"cover":coverage::evidence(local)});
                source["displayed"]["scope"] = serde_json::json!(coverage::scope(local));
                source["displayed"]["logical_connections_visible"] = serde_json::json!(
                    local
                        .visibility
                        .show(sc_view::request::LayerKind::LogicalConnections)
                );
                {
                    source["displayed"]["labels"] = serde_json::json!(coverage::labels(local));
                    source["displayed"]["die_records"] = serde_json::json!(
                        coverage::records(local)
                            .iter()
                            .filter(|r| r.layer == sc_view::request::LayerKind::Die)
                            .map(|r| r.coordinates)
                            .collect::<Vec<_>>()
                    );
                }
                if let Some(layer) = local.canvas_layer {
                    let mut colors = std::collections::BTreeMap::<String, usize>::new();
                    let mut labels = Vec::new();
                    ctx.graphics(|graphics| {
                        if let Some(paint) = graphics.get(layer) {
                            for shape in paint.all_entries() {
                                inspect_paint(&shape.shape, &mut colors, &mut labels);
                            }
                        }
                    });
                    source["displayed"]["paint"] =
                        serde_json::json!({"stroke_colors":colors,"source_labels":labels});
                }
            }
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
            let metadata = serde_json::json!({ "viewport": ctx.content_rect(), "docking_hits": hits, "windows": windows, "source":source });
            self.capture_metadata = Some(metadata.clone());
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
                result.map_err(|e| e.to_string()).and_then(|image| {
                    save(&self.path, &image)?;
                    if let Some(check) = self.outline_check {
                        let evidence = check.measure(&image);
                        if let Some(metadata) = &mut self.capture_metadata {
                            metadata["image_dimensions"] = serde_json::json!(image.size);
                            metadata["raw_pixels"] =
                                serde_json::json!({"expectation":check,"evidence":evidence,"required":if matches!(self.probe, Some(CaptureProbe::Click(_))) {"selected-instance"} else {"die-and-selection"}});
                            let file = File::create(self.path.with_extension("json"))
                                .map_err(|e| e.to_string())?;
                            serde_json::to_writer_pretty(file, metadata)
                                .map_err(|e| e.to_string())?;
                        }
                        if matches!(self.probe, Some(CaptureProbe::Click(_))) {
                            evidence.verify_selection()?;
                        } else {
                            evidence.verify()?;
                        }
                    } else if self.probe.is_some() {
                        return Err(
                            "Native pixel acceptance has no source-projected outline expectation"
                                .into(),
                        );
                    }
                    Ok(())
                })
            });
        let result = result.or_else(|| {
            (self.started.elapsed() > Duration::from_secs(30))
                .then(|| Err("Native screenshot timed out after 30 seconds".into()))
        });
        if let Some(result) = result {
            if let Err(error) = &result {
                let probe = match &self.probe {
                    Some(probe) => probe.failure_metadata(&ctx),
                    _ => serde_json::Value::Null,
                };
                let open_error = self.app.local_error().map(str::to_owned);
                let local=self.app.local_for_review().map(|local|serde_json::json!({"ready":local.ready(),"settled":local.review_view_settled(),"cover":coverage::evidence(local),"scale":local.viewport.scale(),"visible_bounds_xywh":local.canvas.map(|canvas|{let bounds=local.viewport.visible_bounds(canvas);[bounds.x,bounds.y,bounds.width,bounds.height]}),"input_frame":self.input_frame,"last_input_frame":self.inputs.iter().map(Input::frame).max(),"status":local.status,"disconnected":local.disconnected,"displayed":local.displayed_key(),"observed":local.observed_status(),"selected":local.inspection.selected,"properties":local.inspection.properties.as_deref(),"full_bounds":local.inspection.full_bounds,"rows":local.inspection.rows.as_ref().map(|page|page.data.iter().take(16).collect::<Vec<_>>())}));
                let failure = serde_json::json!({"error":error,"review_elapsed_ns":self.started.elapsed().as_nanos(),"raw_input_frames":self.frames,"probe":probe,"open_error":open_error,"local":local,"viewport":ctx.content_rect()});
                if let Ok(file) = File::create(self.path.with_extension("failure.json")) {
                    let _ = serde_json::to_writer_pretty(file, &failure);
                }
            }
            if let Ok(mut outcome) = self.outcome.lock() {
                *outcome = Some(result);
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        ctx.request_repaint_after(measure::HARNESS_POLL);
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

struct ReviewSettings {
    app: Option<String>,
    persistence: Option<tempfile::TempDir>,
}

fn review_settings(path: Option<&String>) -> Result<ReviewSettings, Box<dyn std::error::Error>> {
    let mut persistence = None;
    let saved = if let Some(path) = path.filter(|p| !p.is_empty()) {
        if std::fs::metadata(path)?.len() > 256 * 1024 {
            return Err("Review settings exceed 256 KiB".into());
        }
        use std::io::Read as _;
        let mut text = String::new();
        File::open(path)?
            .take(256 * 1024 + 1)
            .read_to_string(&mut text)?;
        let app = extract_review_settings(&text)?;
        if ron::from_str::<std::collections::BTreeMap<String, String>>(&text)
            .is_ok_and(|storage| storage.contains_key("egui"))
        {
            let copy = tempfile::Builder::new()
                .prefix("sc-ui-review-settings-")
                .tempdir()?;
            std::fs::write(copy.path().join("app.ron"), text)?;
            persistence = Some(copy);
        }
        Some(app)
    } else {
        None
    };
    Ok(ReviewSettings {
        app: saved,
        persistence,
    })
}
fn extract_review_settings(text: &str) -> Result<String, String> {
    if text.len() > 256 * 1024 {
        return Err("Review settings exceed 256 KiB".into());
    }
    // Existing raw application JSON remains accepted, including invalid data
    // used to review the normal settings diagnostic.
    let mut storage: std::collections::BTreeMap<String, String> = match ron::from_str(text) {
        Ok(storage) => storage,
        Err(error) if text.contains("siliconcraft.ui.v1") => {
            return Err(format!("Cannot read review storage: {error}"));
        }
        Err(_) => return Ok(text.into()),
    };
    storage
        .remove("siliconcraft.ui.v1")
        .ok_or_else(|| "Review storage has no siliconcraft.ui.v1 settings".into())
}

#[test]
fn review_settings_extracts_app_storage_and_preserves_raw_input() {
    let raw = r#"{"version":1,"brightness":"Dark","workspace":"{}"}"#;
    assert_eq!(extract_review_settings(raw).unwrap(), raw);
    let storage = ron::to_string(&std::collections::BTreeMap::from([
        ("siliconcraft.ui.v1", raw),
        ("egui", "unrelated"),
    ]))
    .unwrap();
    assert_eq!(extract_review_settings(&storage).unwrap(), raw);
    assert!(
        extract_review_settings("{\"siliconcraft.ui.v1\": false}")
            .unwrap_err()
            .starts_with("Cannot read review storage:")
    );
    assert_eq!(
        extract_review_settings(r#"{"egui":"unrelated"}"#).unwrap_err(),
        "Review storage has no siliconcraft.ui.v1 settings"
    );
    assert_eq!(
        extract_review_settings(&"x".repeat(256 * 1024 + 1)).unwrap_err(),
        "Review settings exceed 256 KiB"
    );
}

#[test]
fn review_settings_copies_framework_memory_without_touching_source() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("app.ron");
    let text = ron::to_string(&std::collections::BTreeMap::from([
        ("siliconcraft.ui.v1", "raw app settings"),
        ("egui", "framework memory"),
        ("window", "saved window"),
    ]))
    .unwrap();
    std::fs::write(&source, &text).unwrap();
    let settings = review_settings(Some(&source.to_string_lossy().into_owned())).unwrap();
    assert_eq!(settings.app.as_deref(), Some("raw app settings"));
    let copy = settings
        .persistence
        .as_ref()
        .unwrap()
        .path()
        .join("app.ron");
    assert_ne!(copy, source);
    assert_eq!(std::fs::read_to_string(&copy).unwrap(), text);
    std::fs::write(copy, "changed copy").unwrap();
    assert_eq!(std::fs::read_to_string(source).unwrap(), text);
}
fn checkpoint_digest(path: &std::path::Path) -> Result<String, std::io::Error> {
    use sha2::{Digest as _, Sha256};
    use std::{fmt::Write as _, io::Read as _};
    let mut input = File::open(path)?;
    let mut hash = Sha256::new();
    let mut bytes = [0; 8192];
    loop {
        let count = input.read(&mut bytes)?;
        if count == 0 {
            break;
        }
        hash.update(&bytes[..count]);
    }
    let mut output = String::with_capacity(64);
    for byte in hash.finalize() {
        write!(output, "{byte:02x}").map_err(std::io::Error::other)?;
    }
    Ok(output)
}

fn review_console_source_mode(live: bool, state: &str) -> Result<(), &'static str> {
    if live && state == "readonly-refusal" {
        return Err("Console readonly-refusal review requires a read-only checkpoint session");
    }
    if !live && state.starts_with("observations") {
        return Err("Observation review requires an owned live session and fresh Work directory");
    }
    Ok(())
}

const CLICK_ARGUMENT: usize = 19;
fn review_argument_count(args: &[String]) -> Result<(), &'static str> {
    if !(4..=CLICK_ARGUMENT + 1).contains(&args.len()) {
        return Err(
            "Expected OUTPUT.png WIDTH HEIGHT PANEL [INPUT_JSON] [BRIGHTNESS] [SYSTEM_THEME] [SETTINGS_JSON_PATH] (use cargo xtask ui-review)",
        );
    }
    if args
        .get(CLICK_ARGUMENT)
        .is_some_and(|arg| !matches!(arg.as_str(), "verify-click" | "verify-click-zoom"))
    {
        return Err("The twentieth review argument must be verify-click or verify-click-zoom");
    }
    Ok(())
}
fn review_click_mode(
    args: &[String],
    inputs_empty: bool,
) -> Result<Option<click::ClickMode>, &'static str> {
    let mode = match args.get(CLICK_ARGUMENT).map(String::as_str) {
        Some("verify-click") => Some(click::ClickMode::CloseUp),
        Some("verify-click-zoom") => Some(click::ClickMode::Zoom),
        _ => None,
    };
    let click = mode.is_some();
    let arg = |index| args.get(index).map_or("", String::as_str);
    if click
        && (arg(8).is_empty()
            || arg(9).is_empty()
            || arg(10) == "net"
            || (arg(10) != "verify" && arg(12).is_empty())
            || [13, 14, 15, 17, 18]
                .into_iter()
                .any(|index| !arg(index).is_empty())
            || !inputs_empty)
    {
        return Err(
            "Click review requires independent local/source expectations, checkpoint, matching executable and no other input or capture mode",
        );
    }
    if mode == Some(click::ClickMode::Zoom) && arg(12).is_empty() {
        return Err("Click zoom review requires independent two-cell source expectations");
    }
    Ok(mode)
}

#[expect(
    clippy::disallowed_methods,
    reason = "Wall time bounds the native screenshot deadline; no design data depends on it."
)]
#[allow(
    clippy::too_many_lines,
    reason = "native review options preserve the existing positional helper contract"
)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|arg| arg == "--verify-existing") {
        if args.len() != 2 {
            return Err("Expected --verify-existing CAPTURE.png".into());
        }
        println!(
            "{}",
            serde_json::to_string_pretty(&pixels::verify_existing(std::path::Path::new(
                &args[1]
            ))?)?
        );
        return Ok(());
    }
    review_argument_count(&args)?;
    let path = PathBuf::from(&args[0]);
    let width: u16 = args[1].parse()?;
    let height: u16 = args[2].parse()?;
    if !(900..=2560).contains(&width) || !(600..=1600).contains(&height) {
        return Err("Review size must be 900..2560 by 600..1600 points".into());
    }
    let style_preview = args[3] == "layer-styles";
    let panel = if args[3] == "default" || style_preview {
        None
    } else {
        Some(
            Panel::ALL
                .into_iter()
                .find(|panel| panel.label().eq_ignore_ascii_case(&args[3]))
                .ok_or("Unknown review panel")?,
        )
    };
    let mut measurement = None;
    let inputs: Vec<Input> = if let Some(json) = args.get(4) {
        if json.len() > 64 * 1024 {
            return Err("Input JSON exceeds 64 KiB".into());
        }
        if json.trim_start().starts_with('{') {
            measurement = Some(measure::Request::parse(json)?);
            Vec::new()
        } else {
            serde_json::from_str(json)?
        }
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
    let ReviewSettings {
        app: saved,
        persistence,
    } = review_settings(args.get(7))?;
    let checkpoint = args.get(8).filter(|s| !s.is_empty()).map(PathBuf::from);
    let executable = args.get(9).filter(|s| !s.is_empty()).map(PathBuf::from);
    let verify_net = args.get(10).is_some_and(|s| s == "net");
    let verify = verify_net || args.get(10).is_some_and(|s| s == "verify");
    let empty = args.get(11).is_some_and(|s| s == "empty");
    let is_live = args.get(13).is_some_and(|s| s == "live");
    let work = args.get(14).filter(|s| !s.is_empty()).map(PathBuf::from);
    let verify_live = args.get(15).is_some_and(|s| s == "verify-live");
    let live_state = args.get(16).cloned().unwrap_or_else(|| "ready".into());
    let verify_console = args.get(17).is_some_and(|s| s == "verify-console");
    let console_state = args.get(18).cloned().unwrap_or_default();
    let metrics_pair = if verify_console && console_state == "metrics-report" {
        let helper = std::env::current_exe()?;
        let companion = executable
            .as_ref()
            .ok_or("Metrics requires a matching companion")?;
        Some(
            serde_json::json!({"protocol":sc_view::request::Version::CURRENT,"helper":{"path":helper,"sha256":checkpoint_digest(&helper)?},"companion":{"path":companion,"sha256":checkpoint_digest(companion)?}}),
        )
    } else {
        None
    };
    let verify_click = review_click_mode(&args, inputs.is_empty())?;
    if measurement.is_some()
        && (!is_live
            || checkpoint.is_none()
            || executable.is_none()
            || work.is_none()
            || verify
            || verify_live
            || verify_console
            || verify_click.is_some()
            || args.get(12).is_some_and(|s| !s.is_empty()))
    {
        return Err(
            "Measurement requires an independent live checkpoint and Work directory".into(),
        );
    }
    if verify_console {
        review_console_source_mode(is_live, &console_state)?;
    }
    if verify_console
        && (checkpoint.is_none()
            || executable.is_none()
            || ![
                "help",
                "commands",
                "query",
                "metrics-report",
                "readonly-refusal",
                "busy",
                "paused",
                "finishing",
                "observations",
                "observations-gap",
                "observations-console",
            ]
            .contains(&console_state.as_str())
            || console_state == "paused" && !is_live
            || verify
            || verify_live
            || args.get(12).is_some_and(|s| !s.is_empty()))
    {
        return Err("Console review requires explicit source, matching executable and compatible console state".into());
    }
    if !verify_console && !console_state.is_empty() {
        return Err("Console state requires --verify-console".into());
    }
    if !["ready", "paused", "unavailable", "failed", "open"].contains(&live_state.as_str()) {
        return Err("Unknown live review state".into());
    }
    if (verify_live || work.is_some() || is_live)
        && (work.is_none() || checkpoint.is_none() || !is_live)
    {
        return Err("Live review requires explicit checkpoint and new Work directory".into());
    }
    let completion: live::Completion = Arc::new(Mutex::new(None));
    let source_hash = checkpoint.as_deref().map(checkpoint_digest).transpose()?;
    let source_path = checkpoint.clone();
    let completion_probe = completion.clone();
    let completion_path = path.with_extension("completion.json");
    let console_metadata_path = path.with_extension("json");
    let console_work = work.clone();
    let service_completion: ServiceCompletion = Arc::new(Mutex::new(None));
    let service_completion_probe = service_completion.clone();
    let source_probe = if let Some(path) = args.get(12).filter(|path| !path.is_empty()) {
        if verify {
            return Err("Source expectations conflict with maintained source verification".into());
        }
        let checkpoint = checkpoint
            .as_ref()
            .ok_or("Source expectations require an explicit checkpoint")?;
        let probe = source::SourceProbe::load(std::path::Path::new(path), checkpoint)?;
        Some(if let Some(mode) = verify_click {
            CaptureProbe::Click(Box::new(probe.into_click(mode)?))
        } else {
            CaptureProbe::Source(probe)
        })
    } else if verify_click.is_some() {
        Some(CaptureProbe::Click(Box::new(click::ClickProbe::local(
            checkpoint
                .as_deref()
                .ok_or("Click checkpoint unavailable")?,
            source_hash
                .as_deref()
                .ok_or("Click source digest unavailable")?,
        ))))
    } else {
        None
    };
    let local = checkpoint.is_some();
    let outcome: Outcome = Arc::new(Mutex::new(None));
    let result = Arc::clone(&outcome);
    let mut options = sc_ui::native_options()?;
    // Restore framework memory and saved window geometry only from our isolated
    // copy. Eframe restores window size even when persist_window is false.
    options.persistence_path = persistence.as_ref().map(|copy| copy.path().join("app.ron"));
    options.persist_window = false;
    options.viewport = options
        .viewport
        .with_inner_size([f32::from(width), f32::from(height)]);
    sc_ui::with_local_shutdown(|workers| {
        eframe::run_native(
            "SiliconCraft Review",
            options,
            Box::new(move |cc| {
                // Only the explicitly supplied settings are read; none are written.
                Ok(Box::new(Review {
                    app: if let Some(checkpoint) = checkpoint {
                        let mut options =
                            sc_ui::LocalOpenOptions::checkpoint(checkpoint, executable);
                        if let Some(command_run) = work {
                            options.mode = sc_ui::LocalMode::Live { command_run };
                        }
                        if live_state == "unavailable" {
                            options.limits.lease_per_client = Some(1);
                        }
                        if console_state == "observations-gap" {
                            options.limits.transient_entries = Some(2);
                        }
                        sc_ui::Workstation::new_configured_for_review_with_settings(
                            cc,
                            options,
                            workers,
                            saved.as_deref(),
                        )
                    } else if empty {
                        sc_ui::Workstation::new_empty_for_review(cc)
                    } else if let Some(saved) = saved.as_deref() {
                        sc_ui::Workstation::new_for_review_with_settings(cc, saved)
                    } else {
                        sc_ui::Workstation::new_for_review(cc)
                    },
                    path,
                    panel,
                    style_preview,
                    brightness,
                    system_theme,
                    frames: 0,
                    inputs,
                    started: Instant::now(),
                    capture: None,
                    outcome,
                    local,
                    probe: if verify_console {
                        Some(CaptureProbe::Console(console::ConsoleProbe::new(
                            console_state,
                        )))
                    } else if verify_live {
                        Some(CaptureProbe::Live(Box::new(live::LiveProbe::new(
                            completion_probe,
                            live_state,
                        ))))
                    } else {
                        source_probe.or_else(|| {
                            verify.then(|| {
                                CaptureProbe::Maintained(probe::LocalProbe::new(verify_net))
                            })
                        })
                    },
                    input_frame: 0,
                    ready_frames: 0,
                    outline_check: None,
                    capture_metadata: None,
                    service_completion: service_completion_probe,
                    measurement: measurement.map(measure::Measurement::new),
                }))
            }),
        )
    })?;
    review_outcome(&result)?;
    if local {
        let driver = if let Some(worker) = completion.lock().map_err(|e| e.to_string())?.take() {
            Some(worker.join().map_err(|_| "Live driver panicked")??)
        } else {
            None
        };
        let mut evidence = completion_evidence(is_live, driver);
        let exit = service_completion
            .lock()
            .map_err(|e| e.to_string())?
            .take()
            .and_then(|observer| observer.lock().ok().and_then(|exit| *exit));
        evidence["service_exit"] = serde_json::json!(exit);
        if let Some(pair) = metrics_pair {
            evidence["pair"] = pair;
        }
        if verify_console {
            let metadata: serde_json::Value =
                serde_json::from_reader(File::open(console_metadata_path)?)?;
            evidence["mode"] = serde_json::json!("local_console");
            evidence["console"] = metadata["source"]["console"].clone();
            evidence["initial"] = metadata["source"]["initial"].clone();
            evidence["observed"] = metadata["source"]["observed"].clone();
            evidence["displayed"] = metadata["source"]["displayed"]["key"].clone();
            if let Some(work) = console_work {
                evidence["work"] = serde_json::json!({"path":work,"retained":work.is_dir()});
            }
            if let Some(line) = evidence["console"]["identity_painted"]
                .as_str()
                .and_then(|text| text.lines().next())
            {
                let words = line.split_whitespace().collect::<Vec<_>>();
                if let ["operation", identity, "·", "request", request] = words.as_slice() {
                    let (incarnation, operation) = identity
                        .split_once(':')
                        .ok_or("invalid painted operation identity")?;
                    evidence["operation"] = serde_json::json!({"incarnation":incarnation.parse::<u64>()?,"operation":operation.parse::<u64>()?,"request":request.parse::<u64>()?});
                }
            }
        }
        if let Some(path) = source_path {
            let after = checkpoint_digest(&path)?;
            if source_hash.as_ref() != Some(&after) {
                return Err("Live review changed source checkpoint bytes".into());
            }
            evidence["source"] =
                serde_json::json!({"path":path,"sha256_before":source_hash,"sha256_after":after});
        }
        serde_json::to_writer_pretty(File::create(completion_path)?, &evidence)?;
    }
    Ok(())
}
