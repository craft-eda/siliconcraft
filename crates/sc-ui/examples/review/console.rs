//! Native Console acceptance through the real widget's painted state and input hook.
use sc_view::{ObjectRef, ViewKey, request::LayerKind};
use serde_json::{Value, json};

pub struct ConsoleProbe {
    state: String,
    phase: u8,
    events: Vec<egui::Event>,
    initial: Option<ViewKey>,
    frozen: Option<sc_render::Scene>,
    metadata: Option<Value>,
    editor: Option<egui::Pos2>,
    run: Option<egui::Pos2>,
    console_metadata: Option<Value>,
    observation_scrolls: u8,
    current_painted: Option<Vec<String>>,
    narrow_layout_step: u8,
    resize_target: Option<egui::Pos2>,
}
impl ConsoleProbe {
    pub fn failure_metadata(&self, ctx: &egui::Context) -> Value {
        let mut labels = Vec::new();
        let mut layers = Vec::new();
        let screen = ctx.content_rect();
        let mut y = screen.top();
        while y < screen.bottom() {
            let mut x = screen.left();
            while x < screen.right() {
                if let Some(layer) = ctx.layer_id_at(egui::pos2(x, y))
                    && !layers.contains(&layer)
                {
                    layers.push(layer);
                }
                x += 32.0;
            }
            y += 32.0;
        }
        ctx.graphics(|graphics| {
            for layer in layers {
                if let Some(paint) = graphics.get(layer) {
                    for entry in paint.all_entries() {
                        collect(&entry.shape, entry.clip_rect, &mut labels);
                    }
                }
            }
        });
        json!({"state":self.state,"phase":self.phase,"initial":self.initial,"console_metadata":self.console_metadata,"scroll_inputs":self.observation_scrolls,"current_painted_before_scroll":self.current_painted,"painted":labels.iter().map(|(_,text)|text).collect::<Vec<_>>()})
    }
    pub fn transient(&self) -> bool {
        matches!(self.state.as_str(), "busy" | "finishing")
    }
    pub fn new(state: String) -> Self {
        Self {
            state,
            phase: 0,
            events: Vec::new(),
            initial: None,
            frozen: None,
            metadata: None,
            editor: None,
            run: None,
            console_metadata: None,
            observation_scrolls: 0,
            current_painted: None,
            narrow_layout_step: 0,
            resize_target: None,
        }
    }
    pub fn input(&mut self, input: &mut egui::RawInput) {
        input.events.append(&mut self.events);
    }
    fn click(&mut self, pos: egui::Pos2, pressed: bool) {
        self.events.push(egui::Event::PointerMoved(pos));
        self.events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
    }
    fn enter(&mut self, pressed: bool) {
        self.key(egui::Key::Enter, pressed);
    }
    fn key(&mut self, key: egui::Key, pressed: bool) {
        self.events.push(egui::Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
    }
    #[allow(
        clippy::too_many_lines,
        reason = "one ordered actual-widget input and capture observation boundary"
    )]
    pub fn poll(
        &mut self,
        app: &mut sc_ui::Workstation,
        ctx: &egui::Context,
    ) -> Result<Option<Value>, String> {
        if let Some(metadata) = &self.metadata
            && self.phase != 6
        {
            return Ok(Some(metadata.clone()));
        }
        let Some(session) = app.local_for_review().filter(|session| session.ready()) else {
            return Ok(None);
        };
        let key = session
            .displayed_key()
            .ok_or("console capture missing displayed key")?;
        let mut labels = Vec::new();
        let mut layers = Vec::new();
        let screen = ctx.content_rect();
        let mut y = screen.top();
        while y < screen.bottom() {
            let mut x = screen.left();
            while x < screen.right() {
                if let Some(layer) = ctx.layer_id_at(egui::pos2(x, y))
                    && !layers.contains(&layer)
                {
                    layers.push(layer);
                }
                x += 32.0;
            }
            y += 32.0;
        }
        ctx.graphics(|graphics| {
            for layer in layers {
                if let Some(paint) = graphics.get(layer) {
                    for entry in paint.all_entries() {
                        collect(&entry.shape, entry.clip_rect, &mut labels);
                    }
                }
            }
        });
        if self.phase == 0 {
            if !labels
                .iter()
                .any(|(_, text)| text.contains("Enter a registry command"))
            {
                return Ok(None);
            }
            self.initial = Some(key);
            self.frozen.clone_from(&session.scene);
            let object = session
                .scene
                .as_ref()
                .and_then(|scene| {
                    scene
                        .records()
                        .iter()
                        .find(|record| record.layer == LayerKind::Instances)
                })
                .and_then(|record| record.object)
                .ok_or("console capture requires a source instance")?;
            session.select(vec![ObjectRef { key, object }]);
            session.browse(sc_ui::Browse::Search(String::new()));
            self.phase = 1;
            return Ok(None);
        }
        if self.phase == 1 {
            if !self.prepare_narrow_layout(ctx)? {
                return Ok(None);
            }
            if session.inspection.properties.is_none() || session.inspection.full_bounds.is_none() {
                return Ok(None);
            }
            let editor = labels
                .iter()
                .find(|(_, text)| text == "sc >")
                .map(|(pos, _)| *pos + egui::vec2(70.0, 6.0))
                .ok_or("native Console editor is not painted")?;
            let run = labels
                .iter()
                .find(|(_, text)| text == "Run")
                .map(|(pos, _)| *pos + egui::vec2(8.0, 6.0))
                .ok_or("native Console Run is not painted")?;
            self.editor = Some(editor);
            self.run = Some(run);
            if self.state == "paused" || self.state.starts_with("observations") {
                session.set_continuous_update(false);
            }
            self.click(editor, true);
            self.phase = 2;
            return Ok(None);
        }
        if self.phase == 2 {
            self.click(self.editor.ok_or("editor position absent")?, false);
            let line = if self.state.starts_with("observations") {
                let sc_ui::LocalMode::Live { command_run } = session.local_mode() else {
                    return Err("Observation review requires owned live Work".into());
                };
                let parent = command_run.join("missing-output-parent");
                if parent.exists() {
                    return Err("Observation refusal fixture parent unexpectedly exists".into());
                }
                let path = parent.join("out.def");
                let path = path
                    .to_str()
                    .ok_or("Observation fixture path is not UTF-8")?;
                format!(
                    "io.write_def --out '{}' --def-version 5.8",
                    path.replace('\'', "'\\''")
                )
            } else {
                match self.state.as_str(){"help"=>"help db.stats","commands"=>"commands db", "query"=>"db stats", "readonly-refusal"|"paused"|"busy"=>"place.global --init center", "finishing"=>return Err("Finishing requires an actual retiring parser observation; native capture cannot synthesize one.".into()),_=>return Err("unknown console state".into())}.into()
            };
            self.events.push(egui::Event::Text(line));
            self.phase = 3;
            return Ok(None);
        }
        if self.phase == 3 {
            if self.state == "readonly-refusal" {
                self.click(self.run.ok_or("Run absent")?, true);
            } else {
                self.enter(true);
            }
            self.phase = 4;
            return Ok(None);
        }
        if self.phase == 4 {
            if self.state == "readonly-refusal" {
                self.click(self.run.ok_or("Run absent")?, false);
            } else {
                self.enter(false);
            }
            self.phase = 5;
            return Ok(None);
        }
        let painted = labels
            .iter()
            .map(|(_, text)| text.as_str())
            .collect::<Vec<_>>();
        if self.phase == 6 {
            if ctx.input(|input| input.smooth_scroll_delta.y.abs() > 0.01) {
                return Ok(None);
            }
            if self.current_painted.is_none() {
                if !painted.contains(&"Session activity")
                    || !painted.contains(&"State: Failed")
                    || !painted.contains(&"io.write_def.s1")
                    || !painted.iter().any(|text| {
                        text.strip_prefix("Attempt: ")
                            .and_then(|attempt| attempt.parse::<u64>().ok())
                            .is_some_and(|attempt| attempt > 0)
                    })
                {
                    return Ok(None);
                }
                self.current_painted =
                    Some(painted.iter().map(|text| (*text).to_owned()).collect());
            }
            let final_receipt = final_receipt_visible(&painted);
            let gap = gap_visible(&painted);
            if !observation_ready(&self.state, &painted) {
                self.metadata = None;
                let past_code = (self.state == "observations-gap" && final_receipt && !gap)
                    || (painted
                        .iter()
                        .any(|text| text.starts_with("First observation "))
                        && !painted
                            .iter()
                            .any(|text| text.starts_with("IO0002 · declared error")));
                self.scroll_diagnostics(ctx, if past_code { 60.0 } else { -60.0 })?;
                return Ok(None);
            }
            let mut metadata = self
                .console_metadata
                .clone()
                .ok_or("Observation capture lost its actual Console terminal")?;
            metadata["observations"] = json!({"painted":painted,"current_painted_before_scroll":self.current_painted,"scroll_inputs":self.observation_scrolls,"diagnostic_final_observed":final_receipt,"diagnostic_final_identity":if final_receipt { painted.iter().find(|text|text.starts_with("session ")).copied() } else { None },"diagnostic_final_disposition":if final_receipt { painted.iter().find(|text|text.starts_with("Policy final ·")).copied() } else { None },"retention_fixture":if self.state=="observations-gap"{Some(2)}else{None},"running_observed":false,"preview_observed":false,"policy_promotion_observed":false,"policy_suppression_observed":false});
            self.metadata = Some(metadata.clone());
            return Ok(Some(metadata));
        }
        let complete = match self.state.as_str() {
            "help" => painted
                .iter()
                .any(|text| text.contains("Usage:") && text.contains("stats")),
            "commands" => painted
                .iter()
                .any(|text| text.contains("db.stats") && text.contains("  ")),
            "query" | "paused" => {
                painted.iter().any(|text| text.contains("Accepted"))
                    && painted
                        .iter()
                        .any(|text| text.starts_with("{\"availability\":"))
            }
            "readonly-refusal" => {
                painted.contains(&"checkpoint commands require Query classification")
                    && painted.iter().any(|text| text.contains("-32006"))
            }
            "busy" => painted.iter().any(|text| text.contains("Busy (-32007)")),
            "observations" | "observations-gap" | "observations-console" => {
                painted.iter().any(|text| text.contains("Rejected"))
                    && painted.iter().any(|text| {
                        text.starts_with("{\"availability\":") && text.contains("IO0002")
                    })
            }
            _ => false,
        };
        if !complete {
            return Ok(None);
        }
        let initial = self.initial.ok_or("console initial key absent")?;
        if self.state == "paused" || self.state.starts_with("observations") {
            if key != initial
                || session.scene.as_ref().map(sc_render::Scene::records)
                    != self.frozen.as_ref().map(sc_render::Scene::records)
            {
                return Err("Console command moved paused geometry".into());
            }
            if self.state == "paused"
                && session.observed_status().and_then(|status| status.key) == Some(initial)
            {
                return Ok(None);
            }
        }
        let geometry = session
            .scene
            .as_ref()
            .ok_or("console scene missing")?
            .records()
            .iter()
            .filter(|record| record.layer == LayerKind::Instances)
            .map(|record| json!({"object":record.object,"bounds":record.coordinates}))
            .collect::<Vec<_>>();
        let raw = painted
            .iter()
            .find(|text| text.starts_with("{\"availability\":"))
            .copied();
        let identity = painted
            .iter()
            .find(|text| text.starts_with("operation "))
            .copied();
        let fixed = painted
            .iter()
            .find(|text| text.contains("recovery ") && text.contains("readiness "))
            .copied();
        let metadata = json!({"state":self.state,"console":{"input_path":"actual native TextEdit and Run/Enter via raw_input_hook","expected":initial,"identity_painted":identity,"terminal_fields_painted":fixed,"raw_report":raw,"painted":painted,"focused":ctx.memory(egui::Memory::focused).map(|id|format!("{id:?}"))},"native_interactions":{"narrow_layout_step":self.narrow_layout_step,"divider_target":self.resize_target,"fit_design_shortcut":self.narrow_layout_step==5},"initial":initial,"observed":session.observed_status(),"accepted_geometry":geometry,"accepted_properties":session.inspection.properties.as_ref().map(|page|&page.data),"source_checkpoint":session.checkpoint});
        if self.state.starts_with("observations") && self.state != "observations-console" {
            self.console_metadata = Some(metadata);
            self.phase = 6;
            app.review_panel(sc_craft_adapter::docking::Panel::Diagnostics, ctx);
            return Ok(None);
        }
        self.metadata = Some(metadata.clone());
        Ok(Some(metadata))
    }

    fn prepare_narrow_layout(&mut self, ctx: &egui::Context) -> Result<bool, String> {
        use craft_ui::docking::{Divider, Hit};
        if ctx.content_rect().width() >= 1000.0 || !self.state.starts_with("observations") {
            return Ok(true);
        }
        match self.narrow_layout_step {
            0 => {
                let hits =
                    craft_ui::docking::DockArea::<sc_craft_adapter::docking::Panel>::hit_rects(
                        ctx,
                        egui::Id::unique("siliconcraft-workspace"),
                    );
                let (_, divider) = hits.iter().find(|(hit, _)| matches!(hit, Hit::Divider(Divider::Split(path)) if path == &[false])).ok_or("Narrow Console divider is absent")?;
                self.resize_target = Some(egui::pos2(
                    divider.center().x,
                    ctx.content_rect().bottom() - 460.0,
                ));
                self.click(divider.center(), true);
            }
            1 => self.events.push(egui::Event::PointerMoved(
                self.resize_target
                    .ok_or("Narrow Console resize target absent")?,
            )),
            2 => self.click(
                self.resize_target
                    .ok_or("Narrow Console resize target absent")?,
                false,
            ),
            3 => self.key(egui::Key::F, true),
            4 => self.key(egui::Key::F, false),
            _ => return Ok(true),
        }
        self.narrow_layout_step += 1;
        Ok(false)
    }

    fn scroll_diagnostics(&mut self, ctx: &egui::Context, delta: f32) -> Result<(), String> {
        use craft_ui::docking::{Divider, Hit};
        let hits = craft_ui::docking::DockArea::<sc_craft_adapter::docking::Panel>::hit_rects(
            ctx,
            egui::Id::unique("siliconcraft-workspace"),
        );
        let Some((_, tab)) = hits
            .iter()
            .find(|(hit, _)| *hit == Hit::Tab(sc_craft_adapter::docking::Panel::Diagnostics))
        else {
            return Ok(());
        };
        let Some((_, divider)) = hits
            .iter()
            .find(|(hit, _)| matches!(hit, Hit::Divider(Divider::Split(path)) if path == &[false]))
        else {
            return Err("Diagnostics content divider is absent".into());
        };
        let point = egui::pos2(tab.center().x, tab.bottom() + 40.0);
        if point.y <= divider.bottom() || !ctx.content_rect().contains(point) {
            return Err("Diagnostics scroll target is outside its actual panel".into());
        }
        if self.observation_scrolls == 16 {
            return Err(
                "Diagnostics receipt is not fully visible after bounded native scrolling".into(),
            );
        }
        self.events.push(egui::Event::PointerMoved(point));
        self.events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
            delta: egui::vec2(0.0, delta),
            modifiers: egui::Modifiers::NONE,
        });
        self.observation_scrolls += 1;
        Ok(())
    }
}
fn final_receipt_visible(painted: &[&str]) -> bool {
    painted
        .iter()
        .any(|text| text.starts_with("IO0002 · declared error"))
        && painted.contains(&"Policy final · reported error")
        && painted
            .iter()
            .any(|text| text.starts_with("session ") && text.contains(" · diagnostic "))
        && painted
            .iter()
            .any(|text| text.starts_with("First observation "))
}
fn gap_visible(painted: &[&str]) -> bool {
    painted.iter().any(|text| {
        text.strip_prefix("Observation history unavailable: sequences ")
            .and_then(|range| range.split_once(" through "))
            .and_then(|(first, last)| Some((first.parse::<u64>().ok()?, last.parse::<u64>().ok()?)))
            .is_some_and(|(first, last)| first > 0 && last >= first)
    })
}
fn observation_ready(state: &str, painted: &[&str]) -> bool {
    if state == "observations-gap" {
        gap_visible(painted)
    } else {
        final_receipt_visible(painted)
    }
}
fn collect(shape: &egui::Shape, clip: egui::Rect, labels: &mut Vec<(egui::Pos2, String)>) {
    match shape {
        egui::Shape::Text(text) if clip.contains_rect(text.visual_bounding_rect()) => {
            labels.push((text.pos, text.galley.job.text.clone()));
        }
        egui::Shape::Vec(shapes) => {
            for shape in shapes {
                collect(shape, clip, labels);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn explicit_gap_capture_never_assumes_final_retention() {
        let gap_only = ["Observation history unavailable: sequences 1 through 4"];
        assert!(observation_ready("observations-gap", &gap_only));
        assert!(!observation_ready("observations", &gap_only));
        assert!(!observation_ready("observations-gap", &[]));
        assert!(!observation_ready(
            "observations-gap",
            &["Observation history unavailable: sequences 4 through 1"]
        ));
        let final_only = [
            "IO0002 · declared error",
            "Policy final · reported error",
            "session actual · attempt 1 · Env · task None · diagnostic 0",
            "First observation 3 · last receipt 4",
        ];
        assert!(observation_ready("observations", &final_only));
        assert!(!observation_ready("observations-gap", &final_only));
    }
    #[test]
    fn native_receipt_requires_fully_visible_painted_text() {
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.label("Policy final · reported error");
        });
        output.textures_delta.clear();
        let shape = output
            .shapes
            .iter()
            .find(|shape| matches!(&shape.shape, egui::Shape::Text(_)))
            .unwrap();
        let egui::Shape::Text(text) = &shape.shape else {
            unreachable!()
        };
        let bounds = text.visual_bounding_rect();
        let mut labels = Vec::new();
        collect(&shape.shape, bounds.shrink(1.0), &mut labels);
        assert_eq!(labels, []);
        collect(&shape.shape, bounds.expand(1.0), &mut labels);
        assert_eq!(
            labels,
            [(text.pos, "Policy final · reported error".to_owned())]
        );
    }
}
