//! Native Console acceptance through the real widget's painted state and input hook.
use sc_view::{ObjectRef, RequestId, ViewKey, request::LayerKind};
use serde_json::{Value, json};

#[derive(Clone, Copy)]
struct RowsView {
    visible: bool,
    settled: bool,
    rows: usize,
    die: usize,
    request: Option<RequestId>,
    key: Option<ViewKey>,
}
impl RowsView {
    fn read(session: &sc_ui::Session) -> Self {
        let count = |layer| {
            session.scene.as_ref().map_or(0, |scene| {
                scene
                    .records()
                    .iter()
                    .filter(|record| record.layer == layer)
                    .count()
            })
        };
        Self {
            visible: session.visibility.show(LayerKind::Rows),
            settled: session.review_view_settled(),
            rows: count(LayerKind::Rows),
            die: count(LayerKind::Die),
            request: session.review_view().map(|(_, request)| request),
            key: session.displayed_key(),
        }
    }
    fn evidence(self) -> Value {
        json!({"rows_visible":self.visible,"viewport_settled":self.settled,"rows_records":self.rows,"die_records":self.die,"scene_request":self.request,"key":self.key})
    }
}
#[derive(Default)]
struct RowsSetup {
    step: u8,
    target: Option<egui::Rect>,
    before: Option<RowsView>,
    input_frame: u64,
    press: Option<u64>,
    release: Option<u64>,
    observed: Option<Value>,
}
impl RowsSetup {
    fn input(&mut self, events: &[egui::Event]) {
        self.input_frame += 1;
        for event in events {
            if let egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                ..
            } = event
                && self.target.is_some_and(|target| target.center() == *pos)
            {
                if *pressed && self.press.is_none() {
                    self.press = Some(self.input_frame);
                }
                if !pressed && self.release.is_none() {
                    self.release = Some(self.input_frame);
                }
            }
        }
    }
    fn ready(&self, view: &RowsView) -> bool {
        rows_scene_ready(
            view,
            self.before
                .and_then(|before| before.request)
                .zip(view.request)
                .is_some_and(|(before, after)| before != after),
            self.press
                .zip(self.release)
                .is_some_and(|(press, release)| press > 0 && press.checked_add(1) == Some(release)),
        )
    }
}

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
    selected: Option<ObjectRef>,
    rows_setup: Box<RowsSetup>,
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
            selected: None,
            rows_setup: Box::default(),
        }
    }
    pub fn input(&mut self, input: &mut egui::RawInput) {
        self.rows_setup.input(&self.events);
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
            && !matches!(self.phase, 6 | 7)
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
        let mut terminal = Vec::new();
        let mut cells = Vec::new();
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
        collect_frame(
            ctx,
            &layers,
            self.state == "metrics-report",
            &mut labels,
            &mut terminal,
            &mut cells,
        );
        if self.phase == 0 {
            if !labels
                .iter()
                .any(|(_, text)| text.contains("Enter a registry command"))
            {
                return Ok(None);
            }
            self.initial = Some(key);
            if self.state != "metrics-report" {
                self.frozen.clone_from(&session.scene);
            }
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
            let selected = ObjectRef { key, object };
            self.selected = Some(selected);
            session.select(vec![selected]);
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
            if self.state == "metrics-report" {
                if !self.prepare_rows(ctx, &layers, RowsView::read(session))? {
                    return Ok(None);
                }
                if Some(key) != self.initial
                    || session.inspection.selected.as_slice() != self.selected.as_slice()
                {
                    return Err(
                        "Metrics visibility setup changed source authority or selection".into(),
                    );
                }
                self.frozen.clone_from(&session.scene);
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
                match self.state.as_str(){"help"=>"help db.stats","commands"=>"commands db", "query"=>"db stats", "metrics-report"=>"place.check --require report", "readonly-refusal"|"paused"|"busy"=>"place.global --init center", "finishing"=>return Err("Finishing requires an actual retiring parser observation; native capture cannot synthesize one.".into()),_=>return Err("unknown console state".into())}.into()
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
        if self.phase == 7 {
            let visibility = RowsView::read(session);
            if !self.rows_setup.ready(&visibility) {
                return Ok(None);
            }
            self.check_metrics_geometry(session, key)?;
            let mut metadata = self
                .console_metadata
                .clone()
                .ok_or("Metrics lost its Console terminal")?;
            let identity = metadata["console"]["identity_painted"]
                .as_str()
                .and_then(|text| text.lines().next())
                .ok_or("Metrics terminal identity missing")?;
            let visible = cells
                .iter()
                .filter_map(|cell| cell["visible"].as_str())
                .collect::<Vec<_>>();
            if !metrics_ready(&visible, identity) {
                return Ok(None);
            }
            metadata["metrics"] = json!({"painted":visible,"cells":cells,"visibility":visibility.evidence(),"displayed_geometry":session.scene.as_ref().map(|scene|scene.records().iter().filter(|record|record.layer==LayerKind::Instances).map(|record|json!({"object":record.object,"bounds":record.coordinates})).collect::<Vec<_>>())});
            self.metadata = Some(metadata.clone());
            return Ok(Some(metadata));
        }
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
            "metrics-report" => terminal
                .iter()
                .any(|text| text.starts_with("{\"availability\":")),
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
        if self.state == "metrics-report" {
            self.check_metrics_geometry(session, key)?;
        }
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
        let terminal_painted = terminal.iter().map(String::as_str).collect::<Vec<_>>();
        let source_text = if self.state == "metrics-report" {
            &terminal_painted
        } else {
            &painted
        };
        let raw = source_text
            .iter()
            .find(|text| text.starts_with("{\"availability\":"))
            .copied();
        let identity = source_text
            .iter()
            .find(|text| text.starts_with("operation "))
            .copied();
        let fixed = source_text
            .iter()
            .find(|text| text.contains("recovery ") && text.contains("readiness "))
            .copied();
        let metadata = json!({"state":self.state,"console":{"input_path":"actual native TextEdit and Run/Enter via raw_input_hook","expected":initial,"identity_painted":identity,"terminal_fields_painted":fixed,"raw_report":raw,"painted":painted,"focused":ctx.memory(egui::Memory::focused).map(|id|format!("{id:?}"))},"native_interactions":{"narrow_layout_step":self.narrow_layout_step,"divider_target":self.resize_target,"fit_design_shortcut":self.narrow_layout_step==5},"initial":initial,"initial_selection":self.selected,"observed":session.observed_status(),"accepted_geometry":geometry,"accepted_properties":session.inspection.properties.as_ref().map(|page|&page.data),"source_checkpoint":session.checkpoint});
        if self.state == "metrics-report" {
            verify_metrics_terminal(raw, identity, fixed, initial)?;
            let mut metadata = metadata;
            metadata["native_interactions"]["rows_visibility_setup"] = self
                .rows_setup
                .observed
                .clone()
                .ok_or("Metrics capture lost observed Rows checkbox setup")?;
            metadata["console"]["raw_report_evidence"] =
                json!("complete actual Console galley source; not a fully visible Console excerpt");
            self.console_metadata = Some(metadata);
            self.phase = 7;
            app.review_panel(sc_craft_adapter::docking::Panel::Metrics, ctx);
            return Ok(None);
        }
        if self.state.starts_with("observations") && self.state != "observations-console" {
            self.console_metadata = Some(metadata);
            self.phase = 6;
            app.review_panel(sc_craft_adapter::docking::Panel::Diagnostics, ctx);
            return Ok(None);
        }
        self.metadata = Some(metadata.clone());
        Ok(Some(metadata))
    }

    fn prepare_rows(
        &mut self,
        ctx: &egui::Context,
        layers: &[egui::LayerId],
        view: RowsView,
    ) -> Result<bool, String> {
        match self.rows_setup.step {
            0 => {
                if !view.settled {
                    return Ok(false);
                }
                if !view.visible || view.rows == 0 || view.die == 0 || view.request.is_none() {
                    return Err(
                        "Metrics Rows setup requires actual visible source Rows and Die".into(),
                    );
                }
                let target = rows_checkbox_target(ctx, layers)
                    .ok_or("Metrics actual Placement rows checkbox is not painted")?;
                self.rows_setup.target = Some(target);
                self.rows_setup.before = Some(view);
                self.click(target.center(), true);
                self.rows_setup.step = 1;
                return Ok(false);
            }
            1 => {
                let target = self
                    .rows_setup
                    .target
                    .ok_or("Metrics Rows checkbox target absent")?;
                self.click(target.center(), false);
                self.rows_setup.step = 2;
                return Ok(false);
            }
            _ => {}
        }
        if !self.rows_setup.ready(&view) {
            return Ok(false);
        }
        let target = self
            .rows_setup
            .target
            .ok_or("Metrics Rows checkbox target absent")?;
        let before = self
            .rows_setup
            .before
            .ok_or("Metrics Rows setup initial view absent")?;
        self.rows_setup.observed = Some(
            json!({"input_path":"actual Placement rows checkbox via raw_input_hook","checkbox_rect":[[target.min.x,target.min.y],[target.max.x,target.max.y]],"point":[target.center().x,target.center().y],"press_input_frame":self.rows_setup.press,"release_input_frame":self.rows_setup.release,"before":before.evidence(),"after":view.evidence()}),
        );
        Ok(true)
    }

    fn check_metrics_geometry(&self, session: &sc_ui::Session, key: ViewKey) -> Result<(), String> {
        if Some(key) != self.initial
            || session.scene.as_ref().map(sc_render::Scene::records)
                != self.frozen.as_ref().map(sc_render::Scene::records)
            || session.inspection.selected.as_slice() != self.selected.as_slice()
        {
            return Err("Metrics command changed initial display, scene or selection".into());
        }
        Ok(())
    }

    fn prepare_narrow_layout(&mut self, ctx: &egui::Context) -> Result<bool, String> {
        use craft_ui::docking::{Divider, Hit};
        if self.state != "metrics-report"
            && (ctx.content_rect().width() >= 1000.0 || !self.state.starts_with("observations"))
        {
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
fn metrics_ready(painted: &[&str], identity: &str) -> bool {
    [
        "Final command metrics",
        identity,
        "Accepted · recovery NotNeeded",
        "Retained 8 of 8 rows · omitted 0",
        "place.hpwl.dbu",
        "288560.0",
        "place.hpwl.um",
        "288.56",
        "0.0",
        "Name",
        "Value",
    ]
    .iter()
    .all(|text| painted.contains(text))
        && painted
            .iter()
            .any(|text| text.starts_with("place.violations."))
}

fn verify_metrics_terminal(
    raw: Option<&str>,
    identity: Option<&str>,
    fixed: Option<&str>,
    initial: ViewKey,
) -> Result<(), String> {
    let identity = identity.ok_or("Metrics terminal omitted operation/request context")?;
    let line = identity.lines().next().ok_or("Metrics operation missing")?;
    let words = line.split_whitespace().collect::<Vec<_>>();
    let valid_identity = matches!(words.as_slice(), ["operation", operation, "·", "request", request]
        if operation.split_once(':').is_some_and(|(incarnation, operation)| incarnation.parse::<u64>().is_ok_and(|n| n > 0) && operation == "1")
        && request.parse::<u64>().is_ok_and(|n| n > 0));
    if !valid_identity || !identity.ends_with(&format!("expected: {initial:?}")) {
        return Err("Metrics terminal has wrong operation or source authority".into());
    }
    let fixed = fixed.ok_or("Metrics terminal omitted fixed outcome fields")?;
    if !fixed.starts_with("Accepted · recovery NotNeeded · readiness Ready · publication ")
        || !fixed.ends_with(&format!("result key: {:?}", Some(initial)))
    {
        return Err("Metrics terminal has wrong outcome or returned authority".into());
    }
    let report: Value =
        serde_json::from_str(raw.ok_or("Metrics terminal omitted full raw report")?)
            .map_err(|_| "Metrics terminal report is invalid")?;
    let rows = report["data"]["metrics"]
        .as_array()
        .ok_or("Metrics terminal omitted metrics")?;
    let expected = [
        "place.hpwl.dbu",
        "place.hpwl.um",
        "place.violations.fixed_moved",
        "place.violations.outside_rows",
        "place.violations.off_grid",
        "place.violations.overlap",
        "place.violations.orientation",
        "place.violations.truncated",
    ];
    if report["availability"] != "available"
        || report["data"]["output"]
            != json!({"hpwl_dbu":288_560.0,"hpwl_um":288.56,"objects":30,"nets":26,"violations":[]})
        || report["data"]["diagnostics"] != json!([])
        || rows.len() != 8
        || rows
            .iter()
            .zip(expected)
            .enumerate()
            .any(|(seq, (row, name))| {
                row["name"] != name
                    || row["step"] != "session_command.c1"
                    || row["seq"] != seq
                    || !row["iter"].is_null()
                    || row["value"]
                        != json!(match seq {
                            0 => 288_560.0,
                            1 => 288.56,
                            _ => 0.0,
                        })
            })
    {
        return Err("Metrics terminal disagrees with independent source20 report".into());
    }
    Ok(())
}

fn rows_checkbox_target(ctx: &egui::Context, layers: &[egui::LayerId]) -> Option<egui::Rect> {
    fn shapes(
        shape: &egui::Shape,
        clip: egui::Rect,
        label: &mut Option<(egui::Rect, egui::Rect)>,
        squares: &mut Vec<(egui::Rect, egui::Rect)>,
    ) {
        match shape {
            egui::Shape::Text(text)
                if text.galley.job.text == "Placement rows"
                    && clip.contains_rect(text.visual_bounding_rect()) =>
            {
                *label = Some((
                    egui::Rect::from_min_size(text.pos, text.galley.size()),
                    clip,
                ));
            }
            egui::Shape::Rect(rect)
                if clip.contains_rect(rect.rect)
                    && rect.rect.width() > 9.0
                    && rect.rect.width() <= 24.0
                    && (rect.rect.width() - rect.rect.height()).abs() < 0.01 =>
            {
                squares.push((rect.rect, clip));
            }
            egui::Shape::Vec(children) => {
                for child in children {
                    shapes(child, clip, label, squares);
                }
            }
            _ => {}
        }
    }
    let mut label = None;
    let mut squares = Vec::new();
    ctx.graphics(|graphics| {
        for &layer in layers {
            if let Some(paint) = graphics.get(layer) {
                for entry in paint.all_entries() {
                    shapes(&entry.shape, entry.clip_rect, &mut label, &mut squares);
                }
            }
        }
    });
    let (label, clip) = label?;
    // The separate swatch is 9x9. The real checkbox's larger square precedes
    // that swatch on the same painted row and has the same panel clipping.
    squares
        .into_iter()
        .filter(|(rect, other_clip)| {
            *other_clip == clip
                && rect.right() < label.left()
                && rect.center().y >= label.top()
                && rect.center().y <= label.bottom()
        })
        .max_by(|(left, _), (right, _)| left.right().total_cmp(&right.right()))
        .map(|(rect, _)| rect)
}
fn rows_scene_ready(view: &RowsView, fresh_request: bool, input_delivered: bool) -> bool {
    !view.visible
        && view.settled
        && view.rows == 0
        && view.die > 0
        && fresh_request
        && input_delivered
}

fn collect_frame(
    ctx: &egui::Context,
    layers: &[egui::LayerId],
    metrics: bool,
    labels: &mut Vec<(egui::Pos2, String)>,
    terminal: &mut Vec<String>,
    cells: &mut Vec<Value>,
) {
    let first_cell = cells.len();
    let mut font_ids = Vec::new();
    ctx.graphics(|graphics| {
        for &layer in layers {
            if let Some(paint) = graphics.get(layer) {
                for entry in paint.all_entries() {
                    collect(&entry.shape, entry.clip_rect, labels);
                    if metrics {
                        collect_metrics(
                            &entry.shape,
                            entry.clip_rect,
                            terminal,
                            cells,
                            &mut font_ids,
                        );
                    }
                }
            }
        }
    });
    // Context::graphics holds the Context write lock. Resolve fonts only after
    // that transaction returns; the shape collector has no Context access.
    if !font_ids.is_empty() {
        ctx.fonts_mut(|fonts| {
            for (cell, font) in cells[first_cell..].iter_mut().zip(font_ids) {
                cell["advance"] = json!(fonts.glyph_width(&font, 'M'));
            }
        });
    }
}

// Retain complete source only from the actual Console text shapes. It is not
// classified as fully visible text. Metrics cells record the drawn glyphs and
// their real clipping width separately from the submitted bounded excerpt.
fn collect_metrics(
    shape: &egui::Shape,
    clip: egui::Rect,
    terminal: &mut Vec<String>,
    cells: &mut Vec<Value>,
    font_ids: &mut Vec<egui::FontId>,
) {
    match shape {
        egui::Shape::Text(text) => {
            let source = &text.galley.job.text;
            if source.starts_with("{\"availability\":")
                || source.starts_with("operation ")
                || source.contains("recovery ") && source.contains("readiness ")
            {
                terminal.push(source.clone());
            }
            if clip.contains_rect(text.visual_bounding_rect())
                && let Some(section) = text.galley.job.sections.first()
            {
                let visible = text
                    .galley
                    .rows
                    .iter()
                    .flat_map(|row| row.glyphs.iter().map(|glyph| glyph.chr))
                    .collect::<String>();
                let bounds = text.visual_bounding_rect();
                cells.push(json!({"submitted":source,"visible":visible,"galley_elided":text.galley.elided,"visual_bounds":{"min":[bounds.min.x,bounds.min.y],"max":[bounds.max.x,bounds.max.y]},"clip":{"min":[clip.min.x,clip.min.y],"max":[clip.max.x,clip.max.y]},"position":[text.pos.x,text.pos.y]}));
                font_ids.push(section.format.font_id.clone());
            }
        }
        egui::Shape::Vec(shapes) => {
            for shape in shapes {
                collect_metrics(shape, clip, terminal, cells, font_ids);
            }
        }
        _ => {}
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
    #[ignore = "requires explicit retained SC_UI_METRICS_FRAME failure JSON"]
    fn metrics_saved_light_visible_subset_is_ready() {
        let path =
            std::env::var_os("SC_UI_METRICS_FRAME").expect("explicit Light failure path required");
        let metadata: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        let painted = metadata["probe"]["painted"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_str().unwrap())
            .collect::<Vec<_>>();
        let identity = metadata["probe"]["console_metadata"]["console"]["identity_painted"]
            .as_str()
            .unwrap()
            .lines()
            .next()
            .unwrap();
        assert!(!painted.contains(&"session_command.c1"));
        assert!(metrics_ready(&painted, identity));
    }
    #[test]
    fn metrics_rows_setup_clicks_actual_checkbox_not_its_separate_label() {
        let ctx = egui::Context::default();
        let mut probe = ConsoleProbe::new("metrics-report".into());
        let mut rows_visible = true;
        for step in 0..4 {
            let mut input = egui::RawInput::default();
            probe.input(&mut input);
            let mut output = ctx.run_ui(input, |ui| {
                let mut response = None;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    response = Some(ui.checkbox(&mut rows_visible, "").rect);
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(9.0, 9.0), egui::Sense::hover());
                    ui.painter().rect_stroke(
                        rect,
                        0.0,
                        egui::Stroke::new(1.0, egui::Color32::RED),
                        egui::StrokeKind::Inside,
                    );
                    ui.label("Placement rows");
                });
                let target = rows_checkbox_target(&ctx, &[ui.layer_id()])
                    .expect("actual Placement rows checkbox missing");
                assert!(response.unwrap().contains(target.center()));
                let view = RowsView {
                    visible: rows_visible,
                    settled: step != 2,
                    rows: if step < 3 { 4 } else { 0 },
                    die: 1,
                    request: Some(RequestId(if step < 3 { 1 } else { 2 })),
                    key: None,
                };
                assert_eq!(
                    probe.prepare_rows(&ctx, &[ui.layer_id()], view).unwrap(),
                    step == 3
                );
            });
            output.textures_delta.clear();
        }
        assert!(
            !rows_visible,
            "native checkbox press/release did not change Rows"
        );
        assert_eq!(probe.rows_setup.press, Some(2));
        assert_eq!(probe.rows_setup.release, Some(3));
        assert_eq!(
            probe.rows_setup.observed.as_ref().unwrap()["after"]["scene_request"],
            2
        );
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.checkbox(&mut rows_visible, "unrelated control");
            assert!(rows_checkbox_target(&ctx, &[ui.layer_id()]).is_none());
        });
        output.textures_delta.clear();
    }
    #[test]
    fn metrics_rows_setup_requires_hidden_rows_fresh_settled_scene_and_native_input() {
        let ready = |visible, settled, rows, die, fresh, input| {
            rows_scene_ready(
                &RowsView {
                    visible,
                    settled,
                    rows,
                    die,
                    request: None,
                    key: None,
                },
                fresh,
                input,
            )
        };
        assert!(ready(false, true, 0, 1, true, true));
        for (visible, settled, rows, die, fresh, input) in [
            (true, true, 0, 1, true, true),
            (false, false, 0, 1, true, true),
            (false, true, 4, 1, true, true),
            (false, true, 0, 0, true, true),
            (false, true, 0, 1, false, true),
            (false, true, 0, 1, true, false),
        ] {
            assert!(!ready(visible, settled, rows, die, fresh, input));
        }
    }
    #[test]
    fn metrics_capture_requires_actual_table_and_matching_operation() {
        let painted = [
            "Final command metrics",
            "operation 2:1 · request 17",
            "Accepted · recovery NotNeeded",
            "Retained 8 of 8 rows · omitted 0",
            "place.hpwl.dbu",
            "288560.0",
            "place.hpwl.um",
            "288.56",
            "place.violations.off_grid",
            "0.0",
            "Name",
            "Value",
        ];
        assert!(metrics_ready(&painted, "operation 2:1 · request 17"));
        assert!(!metrics_ready(&[], "operation 2:1 · request 17"));
        assert!(!metrics_ready(&painted, "operation 2:2 · request 17"));
        let mut wrong = painted;
        wrong[5] = "288561.0";
        assert!(!metrics_ready(&wrong, "operation 2:1 · request 17"));
    }
    #[test]
    fn metrics_production_frame_collector_records_narrow_excerpt_without_reentrant_lock() {
        let mut measured = Vec::new();
        for density in [0.75, 1.0, 1.25, 1.5, 2.0, 3.0] {
            let ctx = egui::Context::default();
            ctx.set_pixels_per_point(density);
            sc_craft_adapter::theme::install_fonts(&ctx);
            sc_craft_adapter::theme::apply(&ctx, sc_craft_adapter::theme::Brightness::Light);
            let mut labels = Vec::new();
            let mut terminal = Vec::new();
            let mut cells = Vec::new();
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                let font = sc_craft_adapter::theme::mono(11.5);
                let advance = ui.fonts_mut(|fonts| fonts.glyph_width(&font, 'M'));
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(24.0 * advance, 24.0), egui::Sense::hover());
                let mut child = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(rect)
                        .layout(egui::Layout::left_to_right(egui::Align::Center)),
                );
                child.set_clip_rect(rect.intersect(ui.clip_rect()));
                child.add_sized(
                    rect.size(),
                    egui::Label::new(egui::RichText::new("place.violations.orienta…").font(font))
                        .truncate()
                        .show_tooltip_when_elided(false),
                );
                collect_frame(
                    &ctx,
                    &[ui.layer_id()],
                    true,
                    &mut labels,
                    &mut terminal,
                    &mut cells,
                );
            });
            output.textures_delta.clear();
            let Some(cell) = cells
                .iter()
                .find(|cell| cell["submitted"] == "place.violations.orienta…")
            else {
                eprintln!(
                    "density={density}: no fully visible narrow cell; not counted as a witness"
                );
                continue;
            };
            eprintln!("real Craft narrow density={density} cell: {cell}");
            let prefix = cell["visible"].as_str().unwrap().strip_suffix('…').unwrap();
            assert!("place.violations.orientation".starts_with(prefix));
            measured.push((24 - prefix.chars().count(), cell.clone()));
            assert!(cell["advance"].as_f64().unwrap() > 0.0);
            assert!(
                labels
                    .iter()
                    .any(|(_, text)| text == "place.violations.orienta…")
            );
            assert!(terminal.is_empty());
        }
        assert!(
            !measured.is_empty(),
            "no fully visible real narrow cells were measured"
        );
        assert!(
            measured
                .iter()
                .all(|(_, cell)| cell["galley_elided"] == true),
            "collector omitted actual Galley elision evidence"
        );
    }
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
