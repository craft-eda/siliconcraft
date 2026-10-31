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
}
impl ConsoleProbe {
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
        self.events.push(egui::Event::Key {
            key: egui::Key::Enter,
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
        if let Some(metadata) = &self.metadata {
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
                        collect(&entry.shape, &mut labels);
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
            if self.state == "paused" {
                session.set_continuous_update(false);
            }
            self.click(editor, true);
            self.phase = 2;
            return Ok(None);
        }
        if self.phase == 2 {
            self.click(self.editor.ok_or("editor position absent")?, false);
            let line=match self.state.as_str(){"help"=>"help db.stats","commands"=>"commands db", "query"=>"db stats", "readonly-refusal"|"paused"|"busy"=>"place.global --init center", "finishing"=>return Err("Finishing requires an actual retiring parser observation; native capture cannot synthesize one.".into()),_=>return Err("unknown console state".into())};
            self.events.push(egui::Event::Text(line.into()));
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
            _ => false,
        };
        if !complete {
            return Ok(None);
        }
        let initial = self.initial.ok_or("console initial key absent")?;
        if self.state == "paused" {
            if key != initial
                || session.scene.as_ref().map(sc_render::Scene::records)
                    != self.frozen.as_ref().map(sc_render::Scene::records)
            {
                return Err("Console command moved paused geometry".into());
            }
            if session.observed_status().and_then(|status| status.key) == Some(initial) {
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
        let metadata = json!({"state":self.state,"console":{"input_path":"actual native TextEdit and Run/Enter via raw_input_hook","expected":initial,"identity_painted":identity,"terminal_fields_painted":fixed,"raw_report":raw,"painted":painted,"focused":ctx.memory(egui::Memory::focused).map(|id|format!("{id:?}"))},"initial":initial,"observed":session.observed_status(),"accepted_geometry":geometry,"accepted_properties":session.inspection.properties.as_ref().map(|page|&page.data),"source_checkpoint":session.checkpoint});
        self.metadata = Some(metadata.clone());
        Ok(Some(metadata))
    }
}
fn collect(shape: &egui::Shape, labels: &mut Vec<(egui::Pos2, String)>) {
    match shape {
        egui::Shape::Text(text) => labels.push((text.pos, text.galley.job.text.clone())),
        egui::Shape::Vec(shapes) => {
            for shape in shapes {
                collect(shape, labels);
            }
        }
        _ => {}
    }
}
