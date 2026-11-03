//! Bounded source-cell witness through the actual native canvas input route.
use sc_view::{
    ObjectId, ObjectKind, ObjectRef, ViewKey, request::LayerKind, response::PropertyPage,
};
use serde_json::{Value, json};
#[cfg(test)]
#[path = "click_tests.rs"]
mod tests;

struct ClickInput {
    point: egui::Pos2,
    phase: u8,
    press_frame: Option<u64>,
    release_frame: Option<u64>,
}
impl ClickInput {
    fn new(point: egui::Pos2) -> Self {
        Self {
            point,
            phase: 0,
            press_frame: None,
            release_frame: None,
        }
    }
    fn input(&mut self, input: &mut egui::RawInput, frame: u64) {
        let pressed = match self.phase {
            0 => {
                self.press_frame = Some(frame);
                true
            }
            2 => {
                self.release_frame = Some(frame);
                false
            }
            _ => return,
        };
        input.events.push(egui::Event::PointerMoved(self.point));
        input.events.push(egui::Event::PointerButton {
            pos: self.point,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
        self.phase += 1;
    }
    fn rendered_press(&mut self) {
        if self.phase == 1 {
            self.phase = 2;
        }
    }
    fn verify(&self) -> Result<(), String> {
        match (self.press_frame, self.release_frame) {
            (Some(press), Some(release)) if self.phase == 3 && release > press => Ok(()),
            _ => Err("Click witness requires a rendered primary press and a later release".into()),
        }
    }
}

fn click_point(
    bounds: [i32; 4],
    viewport: &sc_render::Viewport,
    canvas: egui::Rect,
) -> Result<egui::Pos2, String> {
    let [x, y, right, top] = bounds.map(f64::from);
    require(
        right > x && top > y,
        "source instance has no positive physical body",
    )?;
    let point = viewport.world_to_screen([x.midpoint(right), y.midpoint(top)]);
    require(
        canvas.contains(point),
        "independent center is outside the actual canvas",
    )?;
    Ok(point)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClickMode {
    CloseUp,
    Zoom,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    CloseClick,
    Wheel,
    Wider,
    Clear,
    WideClick,
    Complete,
}

struct MarqueeInput {
    start: egui::Pos2,
    end: egui::Pos2,
    phase: u8,
    press_frame: Option<u64>,
    release_frame: Option<u64>,
}
impl MarqueeInput {
    fn input(&mut self, input: &mut egui::RawInput, frame: u64) {
        let (point, pressed) = match self.phase {
            0 => {
                self.press_frame = Some(frame);
                (self.start, Some(true))
            }
            2 => (self.end, None),
            4 => {
                self.release_frame = Some(frame);
                (self.end, Some(false))
            }
            _ => return,
        };
        input.events.push(egui::Event::PointerMoved(point));
        if let Some(pressed) = pressed {
            input.events.push(egui::Event::PointerButton {
                pos: point,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
        }
        self.phase += 1;
    }
    fn rendered(&mut self) {
        if matches!(self.phase, 1 | 3) {
            self.phase += 1;
        }
    }
}
fn camera(session: &sc_ui::Session) -> Value {
    json!({"scale":session.viewport.scale(),"canvas":session.canvas,
        "visible_xywh":session.canvas.map(|c| { let r=session.viewport.visible_bounds(c); [r.x,r.y,r.width,r.height] })})
}
fn wheel_for_die(
    viewport: &sc_render::Viewport,
    canvas: egui::Rect,
    die: [i32; 4],
) -> Result<WheelInput, String> {
    let point = canvas.center();
    let anchor = viewport.screen_to_world(point);
    let [x, y, right, top] = die.map(f64::from);
    let dx = (x - anchor[0]).abs().max((right - anchor[0]).abs());
    let dy = (y - anchor[1]).abs().max((top - anchor[1]).abs());
    let target = ((f64::from(canvas.width()) / 2.0 - 48.0) / dx)
        .min((f64::from(canvas.height()) / 2.0 - 48.0) / dy);
    #[allow(
        clippy::cast_possible_truncation,
        reason = "finite native wheel delta is checked against the existing 10000-point limit"
    )]
    let delta = ((target / viewport.scale()).ln() / 0.002) as f32;
    require(
        target.is_finite()
            && target > 0.0
            && delta.is_finite()
            && delta < 0.0
            && delta.abs() <= 10000.0,
        "die-plus-margin wheel delta is outside the existing finite input limit",
    )?;
    Ok(WheelInput {
        point,
        delta,
        frame: None,
    })
}
fn empty_marquee(
    viewport: &sc_render::Viewport,
    canvas: egui::Rect,
    die: [i32; 4],
) -> Result<MarqueeInput, String> {
    let start = canvas.min + egui::vec2(8.0, 8.0);
    let end = canvas.min + egui::vec2(24.0, 24.0);
    let screen = egui::Rect::from_two_pos(start, end);
    let [x, y, right, top] = die.map(f64::from);
    let die_screen = egui::Rect::from_two_pos(
        viewport.world_to_screen([x, y]),
        viewport.world_to_screen([right, top]),
    );
    require(
        canvas.contains_rect(screen) && !screen.intersects(die_screen) && start.distance(end) > 6.0,
        "fixed outside-die empty marquee has no usable canvas margin",
    )?;
    // The 48-point wheel target leaves rounding headroom above this existing
    // 40-point acceptance margin. Check the actual camera before accepting B.
    require(
        canvas.shrink(40.0).contains_rect(die_screen),
        &format!(
            "settled camera does not contain full independent die plus 40-point margin: die={die:?}, projected={die_screen:?}, canvas={canvas:?}"
        ),
    )?;
    Ok(MarqueeInput {
        start,
        end,
        phase: 0,
        press_frame: None,
        release_frame: None,
    })
}

struct WheelInput {
    point: egui::Pos2,
    delta: f32,
    frame: Option<u64>,
}
impl WheelInput {
    fn input(&mut self, input: &mut egui::RawInput, frame: u64) {
        if self.frame.is_some() {
            return;
        }
        input.events.push(egui::Event::PointerMoved(self.point));
        input.events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
            delta: egui::vec2(0.0, self.delta),
            modifiers: egui::Modifiers::NONE,
        });
        self.frame = Some(frame);
    }
}

#[derive(Default, serde::Serialize)]
struct Timing {
    first_poll: Option<Value>,
    first_ready: Option<Value>,
    fit_requested: Option<Value>,
    first_settled: Option<Value>,
    latest_query_count_change: Option<Value>,
    latest_pending_id_change: Option<Value>,
    latest_poll: Option<Value>,
    #[serde(skip)]
    query_count: Option<u64>,
    #[serde(skip)]
    pending_seen: bool,
    #[serde(skip)]
    pending_id: Option<sc_view::RequestId>,
}

pub struct ClickProbe {
    expected: PropertyPage,
    bounds: [i32; 4],
    die: [i32; 4],
    metadata: Value,
    local: bool,
    fitted: bool,
    key: Option<ViewKey>,
    initial_scope: Option<Value>,
    settled_scope: Option<Value>,
    canvas: Option<egui::Rect>,
    settled_frames: usize,
    click: Option<ClickInput>,
    phase: Phase,
    second: Option<(PropertyPage, [i32; 4])>,
    snapshots: [Option<Value>; 4],
    click_evidence: [Option<Value>; 2],
    clear_evidence: Option<Value>,
    pending_frames: u64,
    wheel: Option<WheelInput>,
    marquee: Option<MarqueeInput>,
    accepted_coverage: Option<Value>,
    settled_camera: Option<Value>,
    empty_before: Option<Value>,
    timing: Timing,
}
fn require(condition: bool, message: &str) -> Result<(), String> {
    if condition {
        Ok(())
    } else {
        Err(format!("Click witness failed: {message}"))
    }
}
fn verify_empty_state(
    selected: &[ObjectRef],
    has_properties: bool,
    clear_required: bool,
    clear_observed: bool,
) -> Result<(), String> {
    require(
        selected.is_empty() && !has_properties,
        "accepted click must start with empty selected values and no previous properties",
    )?;
    require(
        !clear_required || clear_observed,
        "wide click bypassed actual empty marquee",
    )
}
fn scope(session: &sc_ui::Session) -> Result<Value, String> {
    super::coverage::scope(session).ok_or_else(|| "Click witness has no displayed authority".into())
}
fn verify_selection(
    expected: ObjectRef,
    selected: &[ObjectRef],
    page_key: ViewKey,
    page: &PropertyPage,
) -> Result<(), String> {
    require(
        selected == [expected],
        "actual selected full ObjectRef differs from independent source instance",
    )?;
    require(
        page_key == expected.key && page.object == expected.object,
        "actual property scope or object differs from accepted click",
    )
}
impl ClickProbe {
    fn verify_completion(
        &self,
        expected: ObjectRef,
        selected: &[ObjectRef],
        page: Option<&sc_view::response::QueryResult<PropertyPage>>,
        full_bounds: Option<[i32; 4]>,
        scene: &sc_render::Scene,
    ) -> Result<bool, String> {
        self.verified_bounds(expected, scene, full_bounds)?;
        let Some(page) = page else {
            return Ok(false);
        };
        verify_selection(expected, selected, page.key, &page.data)?;
        if self.local {
            super::probe::verify_instance(&page.data, false)?;
        } else {
            super::source::verify_properties(&self.expected, &page.data)?;
        }
        require(
            page.next.is_none() && !page.truncated,
            "actual source property page is incomplete",
        )?;
        Ok(true)
    }
    fn verified_bounds(
        &self,
        expected: ObjectRef,
        scene: &sc_render::Scene,
        full_bounds: Option<[i32; 4]>,
    ) -> Result<[i32; 4], String> {
        require(
            scene.key() == expected.key,
            "selected source geometry has another view key",
        )?;
        if let Some(bounds) = full_bounds {
            require(
                bounds == self.bounds,
                "completed inspection bounds contradict independent source bounds",
            )?;
        }
        scene.records().iter().find(|record| record.layer == LayerKind::Instances
            && record.object == Some(expected.object) && record.coordinates == self.bounds
            && matches!(record.value,sc_view::tile::RecordValue::Rectangle))
            .map(|record|record.coordinates)
            .ok_or_else(||"Click witness failed: exact current instance body differs from independent full source bounds or is missing".into())
    }
    pub fn outline_check(
        &self,
        session: &sc_ui::Session,
        content: egui::Rect,
    ) -> Result<super::pixels::OutlineCheck, String> {
        let expected = ObjectRef {
            key: self.key.ok_or("Click source key unavailable")?,
            object: self.expected.object,
        };
        let bounds = self.verified_bounds(
            expected,
            super::coverage::object_scene(session, expected)
                .ok_or("Click source region unavailable")?,
            session.inspection.full_bounds,
        )?;
        super::pixels::OutlineCheck::from_bounds(session, content, bounds)
    }
    pub fn failure_metadata(&self) -> Value {
        json!({"source":self.metadata,"phase":format!("{:?}",self.phase),"fitted":self.fitted,"settled_frames":self.settled_frames,"timing":self.timing,"timing_semantics":"elapsed_ns shares the wrapper capture deadline origin; fixed UI observations are not service timestamps; pending-ID age includes queue/transport and is not proof of a service soft-deadline violation","snapshots":self.snapshots,"clicks":self.click_evidence,"clear":self.clear_evidence,"pending_frames":self.pending_frames,"expected":self.expected.object,"bounds":self.bounds,"initial_scope":self.initial_scope,"accepted_scope":self.settled_scope,"canvas":self.canvas,"input":self.click.as_ref().map(|c|json!({"phase":c.phase,"point":c.point,"press_frame":c.press_frame,"release_frame":c.release_frame}))})
    }
    fn observe_timing(
        &mut self,
        session: Option<&sc_ui::Session>,
        ctx: &egui::Context,
        elapsed_ns: u128,
    ) {
        let coverage = session.and_then(sc_ui::Session::review_coverage);
        let point = json!({"elapsed_ns":elapsed_ns,"egui_frame":ctx.cumulative_frame_nr(),
            "phase":format!("{:?}",self.phase),"fitted":self.fitted,"settled_frames":self.settled_frames,
            "scope":session.and_then(super::coverage::scope),
            "coverage":coverage.map(|c|json!({"interest_generation":c.interest_generation,
                "tile_requests_revision_total":c.tile_requests,"pending":c.pending,"current_ready":c.current_ready,
                "settled":c.settled,"detail_complete":c.detail_complete,"resource_incomplete":c.resource_incomplete}))});
        self.timing.first_poll.get_or_insert_with(|| point.clone());
        if session.is_some_and(sc_ui::Session::ready) {
            self.timing.first_ready.get_or_insert_with(|| point.clone());
        }
        if session.is_some_and(sc_ui::Session::review_view_settled) {
            self.timing
                .first_settled
                .get_or_insert_with(|| point.clone());
        }
        if let Some(coverage) = coverage {
            if self.timing.query_count != Some(coverage.tile_requests) {
                self.timing.query_count = Some(coverage.tile_requests);
                self.timing.latest_query_count_change = Some(point.clone());
            }
            if !self.timing.pending_seen || self.timing.pending_id != coverage.pending {
                self.timing.pending_seen = true;
                self.timing.pending_id = coverage.pending;
                self.timing.latest_pending_id_change = Some(point.clone());
            }
        }
        self.timing.latest_poll = Some(point);
    }
    pub fn new(expected: PropertyPage, bounds: [i32; 4], die: [i32; 4], metadata: Value) -> Self {
        Self {
            expected,
            bounds,
            die,
            metadata,
            local: false,
            fitted: false,
            key: None,
            initial_scope: None,
            settled_scope: None,
            canvas: None,
            settled_frames: 0,
            click: None,
            phase: Phase::CloseClick,
            second: None,
            snapshots: std::array::from_fn(|_| None),
            click_evidence: std::array::from_fn(|_| None),
            clear_evidence: None,
            pending_frames: 0,
            wheel: None,
            marquee: None,
            accepted_coverage: None,
            settled_camera: None,
            empty_before: None,
            timing: Timing::default(),
        }
    }
    pub fn with_second(mut self, page: PropertyPage, bounds: [i32; 4]) -> Result<Self, String> {
        require(
            page.object != self.expected.object,
            "zoom cells must have distinct independent identities",
        )?;
        self.metadata["independent_cells"] = json!([
            {"object":self.expected.object,"bounds":self.bounds},
            {"object":page.object,"bounds":bounds}
        ]);
        self.second = Some((page, bounds));
        Ok(self)
    }
    fn snapshot(&self, session: &sc_ui::Session, phase: &str, frame: u64) -> Result<Value, String> {
        let (desired, submitted, pending, _) = session.review_view_request();
        Ok(
            json!({"phase":phase,"frame":frame,"camera":camera(session),"scope":scope(session)?,
            "accepted_query":self.accepted_coverage,"desired":desired,"submitted":submitted,"pending_tile":pending,
            "cover":super::coverage::evidence(session),
            "visibility":{"instances":session.visibility.show(LayerKind::Instances),"rows":session.visibility.show(LayerKind::Rows),
                "labels":session.visibility.show(LayerKind::Labels),"pins":session.visibility.show(LayerKind::Pins),
                "port_pins":session.visibility.port_pins,"cell_pins":session.visibility.cell_pins},
            "overlay":session.inspection.overlay().is_some(),"selected":session.inspection.selected,
            "property_guard":session.inspection.properties.as_ref().map(|p|json!({"key":p.key,"object":p.data.object})),
            "properties":session.inspection.properties.as_deref()}),
        )
    }
    fn observe_coverage(&mut self, session: &sc_ui::Session) -> Result<(), String> {
        if session.review_view_settled() {
            self.accepted_coverage =
                Some(json!({"scope":scope(session)?,"rect":session.review_view_request().1}));
        }
        Ok(())
    }
    fn stable(&mut self, session: &sc_ui::Session) -> Result<bool, String> {
        if !session.review_view_settled() {
            self.settled_frames = 0;
            return Ok(false);
        }
        let current = scope(session)?;
        let current_camera = camera(session);
        if self.settled_scope.as_ref() != Some(&current)
            || self.settled_camera.as_ref() != Some(&current_camera)
        {
            self.settled_frames = 0;
            self.settled_scope = Some(current);
            self.settled_camera = Some(current_camera);
            self.canvas = session.canvas;
        }
        self.settled_frames += 1;
        Ok(self.settled_frames >= 3)
    }
    fn observe_pending(&mut self, snapshot: Value) {
        self.pending_frames += 1;
        if self.snapshots[1].is_none() {
            self.snapshots[1] = Some(snapshot);
        }
    }
    fn zoom_step(
        &mut self,
        session: &mut sc_ui::Session,
        ctx: &egui::Context,
    ) -> Result<(), String> {
        let frame = ctx.cumulative_frame_nr();
        if matches!(self.phase, Phase::Wheel | Phase::Wider) {
            if !session.review_view_settled() {
                let snapshot = self.snapshot(session, "first_observed_pending", frame)?;
                self.observe_pending(snapshot);
            }
            if self.wheel.as_ref().and_then(|w| w.frame).is_none() {
                return Ok(());
            }
            self.phase = Phase::Wider;
            if !self.stable(session)? {
                return Ok(());
            }
            let before = self.snapshots[0]
                .as_ref()
                .ok_or("Pre-zoom evidence unavailable")?;
            require(
                before["scope"] != scope(session)? && before["camera"] != camera(session),
                "wheel wider scene and camera must differ from pre-input A",
            )?;
            let marquee = empty_marquee(
                &session.viewport,
                session.canvas.ok_or("Empty marquee canvas unavailable")?,
                self.die,
            )?;
            self.snapshots[2] = Some(self.snapshot(session, "settled_wider", frame)?);
            for point in [marquee.start, marquee.end] {
                require(
                    session.canvas_layer.is_some()
                        && ctx.layer_id_at(point) == session.canvas_layer,
                    "fixed empty marquee is occluded by another UI layer",
                )?;
            }
            self.marquee = Some(marquee);
            self.phase = Phase::Clear;
            return Ok(());
        }
        require(
            session.review_view_settled()
                && self.settled_scope.as_ref() == Some(&scope(session)?)
                && self.settled_camera.as_ref() == Some(&camera(session)),
            "empty marquee camera or authority changed",
        )?;
        let marquee = self
            .marquee
            .as_mut()
            .ok_or("Empty marquee input unavailable")?;
        marquee.rendered();
        if marquee.phase != 5 {
            return Ok(());
        }
        require(
            marquee.release_frame > marquee.press_frame,
            "empty marquee needs separate rendered input frames",
        )?;
        require(
            session.inspection.selected.is_empty() && session.inspection.properties.is_none(),
            "actual outside-die marquee did not clear selection and properties",
        )?;
        self.clear_evidence = Some(json!({"start":marquee.start,"end":marquee.end,
            "start_world":session.viewport.screen_to_world(marquee.start),"end_world":session.viewport.screen_to_world(marquee.end),
            "press_frame":marquee.press_frame,"release_frame":marquee.release_frame,
            "empty_selected":session.inspection.selected,"properties":session.inspection.properties.as_deref(),"scope":scope(session)?}));
        let (page, bounds) = self
            .second
            .take()
            .ok_or("Second independent source cell unavailable")?;
        self.expected = page;
        self.bounds = bounds;
        self.click = None;
        self.settled_frames = 0;
        self.phase = Phase::WideClick;
        Ok(())
    }
    pub fn local(checkpoint: &std::path::Path, sha256: &str) -> Self {
        let mut probe = Self::new(
            PropertyPage {
                object: ObjectId {
                    kind: ObjectKind::Instance,
                    raw: 0,
                },
                properties: vec![],
                geometry: sc_view::response::ObjectGeometry::Available {
                    bounds: [460, 0, 1840, 2720],
                },
            },
            [460, 0, 1840, 2720],
            [0, 0, 29900, 10880],
            json!({"mode":"local-checkpoint","checkpoint":checkpoint,"sha256":sha256,"source":"maintained source20 b0"}),
        );
        probe.local = true;
        probe
    }
    pub fn input(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        match self.phase {
            Phase::Wheel => {
                if let Some(wheel) = &mut self.wheel {
                    wheel.input(input, ctx.cumulative_frame_nr());
                }
            }
            Phase::Clear => {
                if let Some(marquee) = &mut self.marquee {
                    marquee.input(input, ctx.cumulative_frame_nr());
                }
            }
            Phase::CloseClick | Phase::WideClick => {
                if let Some(click) = &mut self.click {
                    click.input(input, ctx.cumulative_frame_nr());
                }
            }
            Phase::Wider | Phase::Complete => {}
        }
    }
    #[allow(
        clippy::too_many_lines,
        clippy::float_cmp,
        reason = "one bounded actual-input sequence compares exactly representable integer source DBU"
    )]
    pub fn poll(
        &mut self,
        app: &mut sc_ui::Workstation,
        ctx: &egui::Context,
        elapsed_ns: u128,
    ) -> Result<Option<Value>, String> {
        self.observe_timing(None, ctx, elapsed_ns);
        if let Some(error) = app.local_error() {
            return Err(error.to_owned());
        }
        let tool = app.review_tool();
        require(tool == "Select", "native toolbar tool is not Select")?;
        let Some(session) = app.local_for_review() else {
            return Ok(None);
        };
        self.observe_timing(Some(session), ctx, elapsed_ns);
        if session.disconnected {
            return Err(session.status.clone());
        }
        if self.key.is_some() {
            require(
                session.inspection_available(),
                "displayed inspection authority expired or became stale",
            )?;
        }
        if !session.ready() {
            return Ok(None);
        }
        if let Some(error) = &session.inspection.error {
            return Err(error.clone());
        }
        let key = super::coverage::key(session).ok_or("Click cover unavailable")?;
        if let Some(expected) = self.key {
            require(key == expected, "displayed source key changed")?;
        } else {
            self.key = Some(key);
            self.initial_scope = Some(scope(session)?);
        }
        require(
            session.visibility.show(LayerKind::Instances)
                && session.visibility.show(LayerKind::Rows)
                && session.visibility.show(LayerKind::Pins)
                && session.visibility.port_pins
                && session.visibility.cell_pins,
            "default cell-body proof requires Instances, Rows and both pin categories visible",
        )?;
        self.observe_coverage(session)?;
        if matches!(self.phase, Phase::Wheel | Phase::Wider | Phase::Clear) {
            self.zoom_step(session, ctx)?;
            return Ok(None);
        }
        let expected = ObjectRef {
            key,
            object: self.expected.object,
        };
        if !self.fitted {
            require(
                session.inspection.selected.is_empty(),
                "initial selection must be empty",
            )?;
            let die = session.die.ok_or("Click source die unavailable")?;
            require(
                [die.x, die.y, die.x + die.width, die.y + die.height] == self.die.map(f64::from),
                "native die differs from independent source",
            )?;
            self.metadata["initial_scene"] = json!({"die":self.die,"scope":self.initial_scope,"cover":super::coverage::evidence(session)});
            let [x, y, right, top] = self.bounds.map(f64::from);
            require(
                right > x && top > y,
                "source instance has no positive physical body",
            )?;
            session.fit_target = Some(sc_render::Rect {
                x,
                y,
                width: right - x,
                height: top - y,
            });
            session.fit_pending = true;
            self.fitted = true;
            self.observe_timing(Some(session), ctx, elapsed_ns);
            self.timing.fit_requested = self.timing.latest_poll.clone();
            return Ok(None);
        }
        if self.click.is_none() {
            verify_empty_state(
                &session.inspection.selected,
                session.inspection.properties.is_some(),
                self.phase == Phase::WideClick,
                self.clear_evidence.is_some(),
            )?;
            require(
                session.inspection.properties.is_none(),
                "previous property page remains before click",
            )?;
            if !self.stable(session)? {
                return Ok(None);
            }
            let canvas = session.canvas.ok_or("Click canvas unavailable")?;
            let scene = super::coverage::object_scene(session, expected)
                .ok_or("Click source region unavailable")?;
            require(
                scene.records().iter().any(|r| {
                    r.layer == LayerKind::Instances
                        && r.object == Some(expected.object)
                        && r.coordinates == self.bounds
                }),
                "settled tile omits the independently supplied full instance body",
            )?;
            let point = click_point(self.bounds, &session.viewport, canvas)?;
            require(
                session.canvas_layer.is_some() && ctx.layer_id_at(point) == session.canvas_layer,
                "independent source center is occluded by another UI layer",
            )?;
            self.empty_before = Some(
                json!({"frame":ctx.cumulative_frame_nr(),"selected":session.inspection.selected,
                "properties":session.inspection.properties.as_deref(),"scope":scope(session)?}),
            );
            self.click = Some(ClickInput::new(point));
            return Ok(None);
        }
        require(
            session.review_view_settled()
                && self.settled_scope.as_ref() == Some(&scope(session)?)
                && session.canvas == self.canvas
                && self.settled_camera.as_ref() == Some(&camera(session)),
            "accepted click viewport or display authority changed",
        )?;
        let point = self.click.as_ref().ok_or("Click input unavailable")?.point;
        require(
            session.canvas_layer.is_some() && ctx.layer_id_at(point) == session.canvas_layer,
            "click center became occluded before release",
        )?;
        let click = self.click.as_mut().ok_or("Click input unavailable")?;
        if click.phase == 1 {
            verify_empty_state(
                &session.inspection.selected,
                session.inspection.properties.is_some(),
                self.phase == Phase::WideClick,
                self.clear_evidence.is_some(),
            )?;
            click.rendered_press();
            return Ok(None);
        }
        if click.phase != 3 {
            return Ok(None);
        }
        click.verify()?;
        let click = self.click.as_ref().ok_or("Click input unavailable")?;
        let index = usize::from(
            self.phase == Phase::WideClick || self.phase == Phase::Complete && self.wheel.is_some(),
        );
        if self.click_evidence[index].is_none() {
            let mut released = self.snapshot(
                session,
                "click_release",
                click.release_frame.ok_or("Release frame unavailable")?,
            )?;
            released["independent_bounds"] = json!(self.bounds);
            released["point_screen"] = json!(click.point);
            released["point_world"] = json!(session.viewport.screen_to_world(click.point));
            released["expected"] = json!(expected);
            released["press_frame"] = json!(click.press_frame);
            released["release_frame"] = json!(click.release_frame);
            released["picker_after_input"] = json!(
                session
                    .inspection
                    .overlay()
                    .and_then(|o| o.pick(
                        session.viewport.screen_to_world(click.point),
                        4.0 / session.viewport.scale(),
                        &session.visibility
                    ))
                    .or_else(|| super::coverage::pick(
                        session,
                        session.viewport.screen_to_world(click.point),
                        4.0 / session.viewport.scale(),
                        &session.visibility
                    ))
            );
            self.click_evidence[index] = Some(released.clone());
            if self.phase == Phase::WideClick {
                self.snapshots[3] = Some(released);
            }
        }
        require(
            session.inspection.selected == [expected],
            "actual canvas release did not select the independent source instance",
        )?;
        if !self.verify_completion(
            expected,
            &session.inspection.selected,
            session.inspection.properties.as_deref(),
            session.inspection.full_bounds,
            super::coverage::object_scene(session, expected)
                .ok_or("Click source region unavailable")?,
        )? {
            return Ok(None);
        }
        let page = session
            .inspection
            .properties
            .as_ref()
            .ok_or("Click properties unavailable")?;
        let mut metadata = self.metadata.clone();
        metadata["click"] = json!({"point_screen":click.point,"point_world_dbu":session.viewport.screen_to_world(click.point),"press_frame":click.press_frame,"release_frame":click.release_frame,"tool":tool,"pins":{"master":true,"port_pins":true,"cell_pins":true},"expected":expected,"selected":session.inspection.selected,"properties":&**page,"bounds":self.bounds,"bounds_source":"exact current Instance record compared with independent full source bounds","inspection_full_bounds":session.inspection.full_bounds,"initial_scope":self.initial_scope,"accepted_scope":self.settled_scope,"final_scope":scope(session)?,"route":"raw_input_hook primary press/render/release/canvas","point_source":"independent full source bounds center","programmatic_setup":"fit_target close-up"});
        metadata["click"]["empty_before_click"] = json!(self.empty_before);
        metadata["click"]["independent_center_dbu"] = json!([
            f64::from(self.bounds[0]).midpoint(f64::from(self.bounds[2])),
            f64::from(self.bounds[1]).midpoint(f64::from(self.bounds[3]))
        ]);
        metadata["click"]["picker_after_input"] = json!(
            session
                .inspection
                .overlay()
                .and_then(|o| o.pick(
                    session.viewport.screen_to_world(click.point),
                    4.0 / session.viewport.scale(),
                    &session.visibility
                ))
                .or_else(|| super::coverage::pick(
                    session,
                    session.viewport.screen_to_world(click.point),
                    4.0 / session.viewport.scale(),
                    &session.visibility
                ))
        );
        if self.phase == Phase::CloseClick && self.second.is_some() {
            self.click_evidence[0] = Some(metadata["click"].clone());
            self.snapshots[0] =
                Some(self.snapshot(session, "before_wheel", ctx.cumulative_frame_nr())?);
            self.wheel = Some(wheel_for_die(
                &session.viewport,
                session.canvas.ok_or("Wheel canvas unavailable")?,
                self.die,
            )?);
            require(
                session.canvas_layer.is_some()
                    && ctx.layer_id_at(self.wheel.as_ref().ok_or("Wheel unavailable")?.point)
                        == session.canvas_layer,
                "wheel canvas center is occluded",
            )?;
            self.phase = Phase::Wheel;
            self.settled_frames = 0;
            return Ok(None);
        }
        if self.phase == Phase::WideClick {
            require(
                self.clear_evidence.is_some(),
                "wide click bypassed actual empty marquee",
            )?;
            self.click_evidence[1] = Some(metadata["click"].clone());
            require(
                self.snapshots[3].is_some(),
                "wide release snapshot unavailable",
            )?;
        }
        if self.wheel.is_none() {
            self.click_evidence[0] = Some(metadata["click"].clone());
        }
        if self.wheel.is_some() {
            metadata["zoom"] = json!({"phase":format!("{:?}",self.phase),"snapshots":self.snapshots,
                "pending_frames":self.pending_frames,"pending_observed":self.snapshots[1].is_some(),
                "wheel":self.wheel.as_ref().map(|w|json!({"point":w.point,"delta":w.delta,"frame":w.frame})),
                "clicks":self.click_evidence,"empty_marquee":self.clear_evidence});
        }
        self.phase = Phase::Complete;
        Ok(Some(metadata))
    }
}
