#![allow(
    clippy::disallowed_methods,
    reason = "bounded same-process measurement only"
)]
use std::time::{Duration, Instant};

use sc_view::{RequestId, client::DisplayRequest};
use serde::{Deserialize, Serialize};

const ATTEMPTS: usize = 128;
const TIMEOUT: Duration = Duration::from_secs(30);
pub const HARNESS_POLL: Duration = Duration::from_millis(32);

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Case {
    OverviewPan,
    OverviewWheel,
    DensePan,
    DenseWheel,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    #[serde(rename = "mode")]
    _mode: Mode,
    case: Case,
    bursts: usize,
    idle_ms: Option<u64>,
}

#[derive(Debug, Deserialize)]
enum Mode {
    #[serde(rename = "measure")]
    Measure,
}

impl Request {
    pub fn parse(json: &str) -> Result<Self, String> {
        let request: Self = serde_json::from_str(json).map_err(|e| e.to_string())?;
        if !(1..=100).contains(&request.bursts) {
            return Err("Measurement bursts must be in 1..=100".into());
        }
        if request
            .idle_ms
            .is_some_and(|ms| ms == 0 || u128::from(ms) > TIMEOUT.as_millis())
        {
            return Err(
                "Measurement idle_ms must be in 1..=30000, within the measurement phase deadline"
                    .into(),
            );
        }
        Ok(request)
    }
}

#[derive(Clone, Copy)]
struct Identity {
    display: DisplayRequest,
    interest_generation: u64,
    layers: [bool; sc_view::request::LayerKind::COUNT],
}

fn mismatch(
    expected: Identity,
    actual: Identity,
    bounds_match: bool,
    settled: bool,
) -> Option<&'static str> {
    if !bounds_match {
        Some("bounds")
    } else if expected.layers != actual.layers {
        Some("layers")
    } else if expected.display.connection != actual.display.connection {
        Some("connection")
    } else if expected.display.lease != actual.display.lease {
        Some("lease")
    } else if expected.display.generation != actual.display.generation {
        Some("generation")
    } else if expected.display.key != actual.display.key {
        Some("key")
    } else if expected.interest_generation != actual.interest_generation {
        Some("interest-generation")
    } else if !settled {
        Some("unsettled")
    } else {
        None
    }
}

fn rank(values: &[u128], percent: usize) -> Option<u128> {
    if values.is_empty() {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    Some(sorted[(percent * sorted.len()).div_ceil(100) - 1])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
struct CounterValues {
    stream_read_bytes: u64,
    stream_written_bytes: u64,
    tile_requests: u64,
    decoded_tiles: u64,
    tile_decode_ns: u64,
    cover_prepare_ns: u64,
    cache_hits: u64,
}
impl CounterValues {
    fn saturated(self) -> bool {
        [
            self.stream_read_bytes,
            self.stream_written_bytes,
            self.tile_requests,
            self.decoded_tiles,
            self.tile_decode_ns,
            self.cover_prepare_ns,
            self.cache_hits,
        ]
        .contains(&u64::MAX)
    }
    fn delta(self, before: Self) -> Option<Self> {
        Some(Self {
            stream_read_bytes: self
                .stream_read_bytes
                .checked_sub(before.stream_read_bytes)?,
            stream_written_bytes: self
                .stream_written_bytes
                .checked_sub(before.stream_written_bytes)?,
            tile_requests: self.tile_requests.checked_sub(before.tile_requests)?,
            decoded_tiles: self.decoded_tiles.checked_sub(before.decoded_tiles)?,
            tile_decode_ns: self.tile_decode_ns.checked_sub(before.tile_decode_ns)?,
            cover_prepare_ns: self.cover_prepare_ns.checked_sub(before.cover_prepare_ns)?,
            cache_hits: self.cache_hits.checked_sub(before.cache_hits)?,
        })
    }
}
#[derive(Clone, Copy, Serialize)]
struct Counters {
    connection: u64,
    #[serde(flatten)]
    values: CounterValues,
}
#[derive(Clone, Copy, Serialize)]
struct CounterSample {
    at_ns: u128,
    connection: u64,
    lease: sc_view::LeaseId,
    generation: u64,
    key: sc_view::ViewKey,
    interest_generation: u64,
    layers: [bool; sc_view::request::LayerKind::COUNT],
    totals: Counters,
}
impl CounterSample {
    fn identity(self) -> Identity {
        Identity {
            display: DisplayRequest {
                connection: self.connection,
                lease: self.lease,
                generation: self.generation,
                key: self.key,
            },
            interest_generation: self.interest_generation,
            layers: self.layers,
        }
    }
    fn read(session: &impl View, at_ns: u128) -> Option<Self> {
        let totals = session.counters()?;
        let (display, interest_generation) = session.view()?;
        let (_, layers, _) = session.measurement(bounds(session)?);
        Some(Self {
            at_ns,
            connection: display.connection,
            lease: display.lease,
            generation: display.generation,
            key: display.key,
            interest_generation,
            layers,
            totals,
        })
    }
}
#[derive(Serialize)]
struct CounterInterval {
    before_input: Option<CounterSample>,
    endpoint: Option<CounterSample>,
    connection_delta: Option<CounterValues>,
    unavailable_reason: Option<&'static str>,
    view_comparison: &'static str,
}
impl CounterInterval {
    fn new() -> Self {
        Self {
            before_input: None,
            endpoint: None,
            connection_delta: None,
            unavailable_reason: Some("review-metrics disabled or counter snapshot unavailable"),
            view_comparison: "no-target",
        }
    }
    fn finish(&mut self, endpoint: Option<CounterSample>, target: Option<Identity>) {
        self.endpoint = endpoint;
        self.connection_delta = None;
        self.view_comparison = "no-target";
        self.unavailable_reason = Some("review-metrics disabled or counter snapshot unavailable");
        let (Some(before), Some(after)) = (self.before_input, endpoint) else {
            return;
        };
        self.view_comparison = if before.identity().display != after.identity().display {
            "display-authority-changed"
        } else if before.layers != after.layers {
            "layers-changed"
        } else if let Some(target) = target {
            mismatch(target, after.identity(), true, true).unwrap_or("accepted-target")
        } else {
            "no-target"
        };
        // Failed and superseded attempts still spent connection traffic. Their
        // arithmetic remains valid on the same connection even when view timing
        // comparison is invalid. Start/end interests are intentionally distinct
        // when input changes the camera; only the endpoint must match the target.
        if before.totals.connection != after.totals.connection
            || before.totals.connection != before.connection
            || after.totals.connection != after.connection
        {
            self.unavailable_reason = Some("connection changed or counter authority mismatched");
            return;
        }
        if before.totals.values.saturated() || after.totals.values.saturated() {
            self.unavailable_reason = Some("counter saturated; interval arithmetic unavailable");
            return;
        }
        self.connection_delta = after.totals.values.delta(before.totals.values);
        self.unavailable_reason = self
            .connection_delta
            .is_none()
            .then_some("counter decreased or reset");
    }
}

#[derive(Serialize)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent observed completion, availability and resource flags in review evidence"
)]
struct SceneSummary {
    connection: u64,
    lease: sc_view::LeaseId,
    generation: u64,
    key: sc_view::ViewKey,
    interest_generation: u64,
    layers: [bool; sc_view::request::LayerKind::COUNT],
    lod: Option<u8>,
    records: usize,
    // Order matches the fixed request layer selector in Session.
    per_layer: [usize; sc_view::request::LayerKind::COUNT],
    truncated: bool,
    unavailable: bool,
    complete: bool,
    #[serde(rename = "proxy_stream_read_bytes")]
    encoded_bytes: Option<u64>,
    retained_bytes: Option<u64>,
    #[serde(rename = "tile_requests_revision_total")]
    tile_requests: Option<u64>,
    source_partial: bool,
    resource_incomplete: bool,
    #[serde(rename = "tile_decode_wall_ns")]
    decode_ns: Option<u128>,
    #[serde(rename = "cover_prepare_wall_ns")]
    preparation_ns: Option<u128>,
}

trait View {
    fn authority_available(&self) -> bool {
        true
    }
    fn counters(&self) -> Option<Counters> {
        None
    }
    fn canvas(&self) -> Option<egui::Rect>;
    fn viewport(&self) -> sc_render::Viewport;
    fn set_viewport(&mut self, viewport: sc_render::Viewport);
    fn settled(&self) -> bool;
    fn view(&self) -> Option<(DisplayRequest, u64)>;
    fn request(&self) -> (Option<RequestId>, Option<u8>);
    fn measurement(
        &self,
        bounds: sc_render::Rect,
    ) -> (
        bool,
        [bool; sc_view::request::LayerKind::COUNT],
        Option<u64>,
    );
    fn summary(
        &self,
        display: DisplayRequest,
        interest_generation: u64,
        layers: [bool; sc_view::request::LayerKind::COUNT],
        lod: Option<u8>,
        retained: Option<u64>,
    ) -> Option<SceneSummary>;
}

impl View for sc_ui::Session {
    fn authority_available(&self) -> bool {
        !self.disconnected && self.inspection_available()
    }
    fn counters(&self) -> Option<Counters> {
        self.review_counters().map(|c| Counters {
            connection: c.connection,
            values: CounterValues {
                stream_read_bytes: c.stream_read_bytes,
                stream_written_bytes: c.stream_written_bytes,
                tile_requests: c.tile_requests,
                decoded_tiles: c.decoded_tiles,
                tile_decode_ns: c.tile_decode_ns,
                cover_prepare_ns: c.cover_prepare_ns,
                cache_hits: c.cache_hits,
            },
        })
    }
    fn canvas(&self) -> Option<egui::Rect> {
        self.canvas
    }
    fn viewport(&self) -> sc_render::Viewport {
        self.viewport
    }
    fn set_viewport(&mut self, viewport: sc_render::Viewport) {
        self.viewport = viewport;
    }
    fn settled(&self) -> bool {
        self.review_view_settled()
    }
    fn view(&self) -> Option<(DisplayRequest, u64)> {
        self.review_coverage()
            .filter(|coverage| coverage.interest_generation != 0 || self.review_cover().is_some())
            .map(|coverage| (coverage.display, coverage.interest_generation))
            .or_else(|| self.review_view().map(|(view, request)| (view, request.0)))
    }
    fn request(&self) -> (Option<RequestId>, Option<u8>) {
        if let Some(coverage) = self.review_coverage() {
            let lod = self.review_cover().and_then(|cover| {
                let mut lods = cover.regions().iter().map(|region| region.scene.lod());
                let first = lods.next()?;
                lods.all(|lod| lod == first).then_some(first)
            });
            (coverage.pending, lod)
        } else {
            let (_, _, pending, lod) = self.review_view_request();
            (pending, lod)
        }
    }
    fn measurement(
        &self,
        bounds: sc_render::Rect,
    ) -> (
        bool,
        [bool; sc_view::request::LayerKind::COUNT],
        Option<u64>,
    ) {
        self.review_measurement(bounds)
    }
    fn summary(
        &self,
        display: DisplayRequest,
        interest_generation: u64,
        layers: [bool; sc_view::request::LayerKind::COUNT],
        lod: Option<u8>,
        retained: Option<u64>,
    ) -> Option<SceneSummary> {
        let coverage = self.review_coverage();
        if super::coverage::key(self) != Some(display.key)
            || !self.review_view_settled()
            || coverage
                .as_ref()
                .is_some_and(|cover| !cover.detail_complete || cover.resource_incomplete)
        {
            return None;
        }
        let records = super::coverage::records(self);
        let mut counts = [0; sc_view::request::LayerKind::COUNT];
        for record in &records {
            let index = match record.layer {
                sc_view::request::LayerKind::Die => 0,
                sc_view::request::LayerKind::Core => 1,
                sc_view::request::LayerKind::Rows => 2,
                sc_view::request::LayerKind::Instances => 3,
                sc_view::request::LayerKind::Pins => 4,
                sc_view::request::LayerKind::Blockages => 5,
                sc_view::request::LayerKind::LogicalConnections => 6,
                sc_view::request::LayerKind::Labels => 7,
                sc_view::request::LayerKind::Density => 8,
                sc_view::request::LayerKind::Routes => 9,
                sc_view::request::LayerKind::Vias => 10,
                sc_view::request::LayerKind::PowerPins => 11,
                sc_view::request::LayerKind::CellObstructions => 12,
            };
            counts[index] += 1;
        }
        let (truncated, unavailable) = if let Some(cover) = self.review_cover() {
            (
                cover
                    .regions()
                    .iter()
                    .any(|region| region.scene.metadata().truncated),
                cover
                    .regions()
                    .iter()
                    .any(|region| !region.scene.metadata().data.unavailable_layers.is_empty()),
            )
        } else {
            let metadata = self.scene.as_ref()?.metadata();
            (
                metadata.truncated,
                !metadata.data.unavailable_layers.is_empty(),
            )
        };
        Some(SceneSummary {
            connection: display.connection,
            lease: display.lease,
            generation: display.generation,
            key: display.key,
            interest_generation,
            layers,
            lod,
            records: records.len(),
            per_layer: counts,
            truncated,
            unavailable,
            complete: coverage.as_ref().map_or(!truncated, |cover| {
                cover.detail_complete && !cover.resource_incomplete
            }),
            encoded_bytes: None,
            retained_bytes: retained,
            tile_requests: coverage.as_ref().map(|cover| cover.tile_requests),
            source_partial: coverage.as_ref().is_some_and(|cover| cover.source_partial),
            resource_incomplete: coverage
                .as_ref()
                .is_some_and(|cover| cover.resource_incomplete),
            decode_ns: None,
            preparation_ns: None,
        })
    }
}

#[derive(Serialize)]
struct Attempt {
    first_input_ns: Option<u128>,
    last_input_ns: Option<u128>,
    camera_paint_ns: Option<u128>,
    scene_paint_ns: Option<u128>,
    initial_bounds: Option<[f64; 4]>,
    final_bounds: Option<[f64; 4]>,
    reset_ns: Option<u128>,
    scene: Option<SceneSummary>,
    failure: Option<String>,
    counter_interval: CounterInterval,
}
impl Attempt {
    fn new() -> Self {
        Self {
            first_input_ns: None,
            last_input_ns: None,
            camera_paint_ns: None,
            scene_paint_ns: None,
            initial_bounds: None,
            final_bounds: None,
            reset_ns: None,
            scene: None,
            failure: None,
            counter_interval: CounterInterval::new(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Setup,
    Origin,
    Input,
    Drain,
    Scene,
    Reset,
    IdleReady,
    Idle,
    Done,
}

#[derive(Clone, Copy, Serialize)]
struct FrameCounts {
    raw_input_frames: u64,
    egui_frames: u64,
}
impl FrameCounts {
    fn delta(self, before: Self) -> Option<Self> {
        Some(Self {
            raw_input_frames: self.raw_input_frames.checked_sub(before.raw_input_frames)?,
            egui_frames: self.egui_frames.checked_sub(before.egui_frames)?,
        })
    }
}
#[derive(Serialize)]
struct IdleEvidence {
    requested_ms: Option<u64>,
    available: bool,
    unavailable_reason: Option<&'static str>,
    start_ns: Option<u128>,
    end_ns: Option<u128>,
    elapsed_ns: Option<u128>,
    start_frames: Option<FrameCounts>,
    end_frames: Option<FrameCounts>,
    raw_frame_delta_including_endpoint: Option<FrameCounts>,
    start_scope: Option<serde_json::Value>,
    end_scope: Option<serde_json::Value>,
    start_geometry: Option<IdleGeometry>,
    end_geometry: Option<IdleGeometry>,
    counter_interval: CounterInterval,
}
impl IdleEvidence {
    fn new(requested_ms: Option<u64>) -> Self {
        Self {
            requested_ms,
            available: false,
            unavailable_reason: Some(if requested_ms.is_some() {
                "idle interval has not reached a stable boundary"
            } else {
                "idle interval not requested"
            }),
            start_ns: None,
            end_ns: None,
            elapsed_ns: None,
            start_frames: None,
            end_frames: None,
            raw_frame_delta_including_endpoint: None,
            start_scope: None,
            end_scope: None,
            start_geometry: None,
            end_geometry: None,
            counter_interval: CounterInterval::new(),
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
struct IdleGeometry {
    canvas_min_max: [f32; 4],
    visible_bounds_xywh: [f64; 4],
}
impl IdleGeometry {
    fn read(session: &impl View) -> Option<Self> {
        let canvas = session.canvas()?;
        let visible = session.viewport().visible_bounds(canvas);
        let geometry = Self {
            canvas_min_max: [canvas.min.x, canvas.min.y, canvas.max.x, canvas.max.y],
            visible_bounds_xywh: array(visible),
        };
        (geometry.canvas_min_max.into_iter().all(f32::is_finite)
            && geometry.visible_bounds_xywh.into_iter().all(f64::is_finite)
            && canvas.width() > 0.0
            && canvas.height() > 0.0
            && visible.width > 0.0
            && visible.height > 0.0)
            .then_some(geometry)
    }
}
fn identity_evidence(id: Identity) -> serde_json::Value {
    serde_json::json!({"connection":id.display.connection,"lease":id.display.lease,
        "generation":id.display.generation,"key":id.display.key,"interest_generation":id.interest_generation,"layers":id.layers})
}
fn current_identity(session: &impl View) -> Option<Identity> {
    let (display, interest_generation) = session.view()?;
    let (_, layers, _) = session.measurement(bounds(session)?);
    Some(Identity {
        display,
        interest_generation,
        layers,
    })
}

pub struct Measurement {
    request: Request,
    epoch: Instant,
    phase_started: Instant,
    phase: Phase,
    origin: Option<sc_render::Viewport>,
    center: egui::Pos2,
    input_frame: usize,
    warm: bool,
    initial_display: Option<DisplayRequest>,
    target: Option<Identity>,
    current: Attempt,
    warmup: Option<Attempt>,
    attempts: Vec<Attempt>,
    successes: usize,
    setup_frames: usize,
    reset_applied: bool,
    bursts_started: usize,
    frames: FrameCounts,
    user_input: bool,
    idle: IdleEvidence,
    idle_identity: Option<Identity>,
    idle_deadline: Option<Instant>,
    idle_arm_deadline: Option<Instant>,
    idle_arm_geometry: Option<IdleGeometry>,
}

fn bounds(session: &impl View) -> Option<sc_render::Rect> {
    session
        .canvas()
        .map(|canvas| session.viewport().visible_bounds(canvas))
}
fn array(rect: sc_render::Rect) -> [f64; 4] {
    [rect.x, rect.y, rect.width, rect.height]
}
fn reset_ready(bounds_match: bool, settled: bool, origin_match: bool) -> bool {
    bounds_match && settled && origin_match
}

impl Measurement {
    pub fn new(request: Request) -> Self {
        let now = Instant::now();
        let idle = IdleEvidence::new(request.idle_ms);
        Self {
            request,
            epoch: now,
            phase_started: now,
            phase: Phase::Setup,
            origin: None,
            center: egui::Pos2::ZERO,
            input_frame: 0,
            warm: true,
            initial_display: None,
            target: None,
            current: Attempt::new(),
            warmup: None,
            attempts: Vec::with_capacity(ATTEMPTS),
            successes: 0,
            setup_frames: 0,
            reset_applied: false,
            bursts_started: 0,
            frames: FrameCounts {
                raw_input_frames: 0,
                egui_frames: 0,
            },
            user_input: false,
            idle,
            idle_identity: None,
            idle_deadline: None,
            idle_arm_deadline: None,
            idle_arm_geometry: None,
        }
    }
    fn transition(&mut self, phase: Phase, now: Instant) {
        self.phase = phase;
        self.phase_started = now;
    }
    fn offset(&self, now: Instant) -> u128 {
        now.duration_since(self.epoch).as_nanos()
    }
    pub fn next_repaint_after(&self) -> Option<Duration> {
        self.next_repaint_after_at(Instant::now())
    }
    fn next_repaint_after_at(&self, now: Instant) -> Option<Duration> {
        match self.phase {
            Phase::Idle => self
                .idle_deadline
                .map(|deadline| deadline.saturating_duration_since(now)),
            Phase::IdleReady => Some(self.idle_arm_deadline.map_or(HARNESS_POLL, |deadline| {
                deadline.saturating_duration_since(now)
            })),
            Phase::Done => None,
            _ => Some(HARNESS_POLL),
        }
    }
    fn begin_idle(&mut self, session: &impl View, scrolling: bool, now: Instant) {
        if scrolling || self.user_input || !session.settled() || !session.authority_available() {
            self.idle_arm_deadline = None;
            self.idle_arm_geometry = None;
            return;
        }
        let Some(id) = current_identity(session) else {
            self.idle_arm_deadline = None;
            self.idle_arm_geometry = None;
            return;
        };
        let Some(geometry) = IdleGeometry::read(session) else {
            self.idle_arm_deadline = None;
            self.idle_arm_geometry = None;
            return;
        };
        if self.idle_arm_geometry != Some(geometry) {
            self.idle_arm_deadline = None;
            self.idle_arm_geometry = Some(geometry);
        }
        let Some(ms) = self.request.idle_ms else {
            self.transition(Phase::Done, now);
            return;
        };
        // Drain a harness repaint scheduled by the preceding active frame.
        // Natural wakes retry this boundary without adding periodic polls.
        if let Some(deadline) = self.idle_arm_deadline {
            if now < deadline {
                return;
            }
        } else {
            let Some(deadline) = now.checked_add(HARNESS_POLL) else {
                self.idle.unavailable_reason = Some("idle drain boundary deadline overflow");
                self.transition(Phase::Done, now);
                return;
            };
            self.idle_arm_deadline = Some(deadline);
            return;
        }
        let Some(deadline) = now.checked_add(Duration::from_millis(ms)) else {
            self.idle.unavailable_reason = Some("idle endpoint deadline overflow");
            self.transition(Phase::Done, now);
            return;
        };
        self.idle.start_ns = Some(self.offset(now));
        self.idle.start_frames = Some(self.frames);
        self.idle.start_scope = Some(identity_evidence(id));
        self.idle.start_geometry = Some(geometry);
        self.idle.counter_interval.before_input = CounterSample::read(session, self.offset(now));
        self.idle_identity = Some(id);
        self.idle_deadline = Some(deadline);
        self.idle.unavailable_reason = Some("idle endpoint not reached");
        self.transition(Phase::Idle, now);
    }
    fn finish_idle(
        &mut self,
        session: Option<&impl View>,
        now: Instant,
        reason: Option<&'static str>,
    ) {
        self.idle.end_ns = Some(self.offset(now));
        self.idle.elapsed_ns = self
            .idle
            .start_ns
            .and_then(|start| self.offset(now).checked_sub(start));
        self.idle.end_frames = Some(self.frames);
        self.idle.raw_frame_delta_including_endpoint = self
            .idle
            .start_frames
            .and_then(|start| self.frames.delta(start));
        self.idle.end_scope = session.and_then(current_identity).map(identity_evidence);
        self.idle.end_geometry = session.and_then(IdleGeometry::read);
        let endpoint = session.and_then(|session| CounterSample::read(session, self.offset(now)));
        self.idle
            .counter_interval
            .finish(endpoint, self.idle_identity);
        self.idle.unavailable_reason = reason.or_else(|| {
            (self.idle.raw_frame_delta_including_endpoint.is_none()
                || self.idle.elapsed_ns.is_none())
            .then_some("idle frame or timestamp counter decreased")
        });
        self.idle.available = self.idle.unavailable_reason.is_none();
        self.transition(Phase::Done, now);
    }
    fn advance_idle(&mut self, session: &impl View, scrolling: bool, now: Instant) {
        let bounds_match = self.idle.start_geometry.is_some()
            && self.idle.start_geometry == IdleGeometry::read(session);
        let reason = if !session.authority_available() {
            Some("inspection authority expired or disconnected during idle")
        } else if self.user_input || scrolling {
            Some("input or scrolling interrupted idle")
        } else if let (Some(expected), Some(actual)) =
            (self.idle_identity, current_identity(session))
        {
            mismatch(expected, actual, bounds_match, session.settled())
        } else {
            Some("idle display identity unavailable")
        };
        if let Some(reason) = reason {
            self.finish_idle(Some(session), now, Some(reason));
        } else if let Some(deadline) = self.idle_deadline {
            if now >= deadline {
                self.finish_idle(Some(session), now, None);
            }
        } else {
            self.finish_idle(
                Some(session),
                now,
                Some("idle endpoint deadline unavailable"),
            );
        }
    }
    fn wheel(&self) -> bool {
        matches!(self.request.case, Case::OverviewWheel | Case::DenseWheel)
    }
    pub fn input(&mut self, input: &mut egui::RawInput) {
        self.input_at(input, Instant::now());
    }
    fn input_at(&mut self, input: &mut egui::RawInput, now: Instant) {
        if self.phase != Phase::Input {
            return;
        }
        let offset = self.offset(now);
        self.current.first_input_ns.get_or_insert(offset);
        self.current.last_input_ns = Some(offset);
        let p = self.center;
        let moved = if self.wheel() {
            p
        } else {
            p + egui::vec2(48.0, 24.0)
        };
        let event = if self.wheel() {
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                delta: egui::vec2(0.0, 60.0),
                modifiers: egui::Modifiers::NONE,
            }
        } else if self.input_frame == 1 {
            egui::Event::PointerMoved(moved)
        } else {
            egui::Event::PointerButton {
                pos: if self.input_frame == 0 { p } else { moved },
                button: egui::PointerButton::Middle,
                pressed: self.input_frame == 0,
                modifiers: egui::Modifiers::NONE,
            }
        };
        if self.input_frame == 0 {
            input.events.push(egui::Event::PointerMoved(p));
        }
        input.events.push(event);
        self.input_frame += 1;
        if self.input_frame == 3 {
            self.transition(Phase::Drain, now);
        }
    }
    fn fail(&mut self, session: &impl View, reason: &str, now: Instant) {
        self.current.failure = Some(reason.to_owned());
        let endpoint = CounterSample::read(session, self.offset(now));
        self.current.counter_interval.finish(endpoint, self.target);
        self.transition(Phase::Reset, now);
    }
    #[allow(
        clippy::too_many_lines,
        reason = "ordered measurement lifecycle at the post-paint boundary"
    )]
    pub fn after_paint(
        &mut self,
        app: &mut sc_ui::Workstation,
        ctx: &egui::Context,
        raw_input_frames: u64,
    ) -> bool {
        let now = Instant::now();
        self.frames = FrameCounts {
            raw_input_frames,
            egui_frames: ctx.cumulative_frame_nr(),
        };
        self.user_input = ctx.input(|i| !i.events.is_empty());
        let Some(session) = app.local_for_review() else {
            if matches!(self.phase, Phase::Idle | Phase::IdleReady) {
                self.finish_idle(
                    None::<&sc_ui::Session>,
                    now,
                    Some("session unavailable during idle"),
                );
                return true;
            }
            if now.duration_since(self.phase_started) > TIMEOUT {
                self.current.failure = Some("session setup timeout".into());
                self.attempts
                    .push(std::mem::replace(&mut self.current, Attempt::new()));
                self.transition(Phase::Done, now);
                return true;
            }
            return false;
        };
        if let Some(error) = super::coverage::refusal(session) {
            if matches!(self.phase, Phase::Idle | Phase::IdleReady) {
                self.finish_idle(Some(session), now, Some(error));
                return true;
            }
            self.current.failure = Some(error.into());
            let endpoint = CounterSample::read(session, self.offset(now));
            self.current.counter_interval.finish(endpoint, self.target);
            self.attempts
                .push(std::mem::replace(&mut self.current, Attempt::new()));
            self.transition(Phase::Done, now);
            return true;
        }
        let scrolling =
            ctx.input(|i| i.is_scrolling() || i.smooth_scroll_delta != egui::Vec2::ZERO);
        self.advance_at(session, scrolling, now)
    }
    #[allow(
        clippy::too_many_lines,
        reason = "ordered measurement lifecycle at the post-paint boundary"
    )]
    fn advance_at(&mut self, session: &mut impl View, scrolling: bool, now: Instant) -> bool {
        if self.phase == Phase::Idle {
            self.advance_idle(session, scrolling, now);
            return self.phase == Phase::Done;
        }
        if self.phase == Phase::IdleReady && now.duration_since(self.phase_started) > TIMEOUT {
            self.idle.unavailable_reason = Some("idle stable-boundary timeout");
            self.transition(Phase::Done, now);
        }
        if self.phase != Phase::Done && now.duration_since(self.phase_started) > TIMEOUT {
            if matches!(self.phase, Phase::Setup | Phase::Origin | Phase::Reset) {
                self.current.failure = Some(match self.current.failure.take() {
                    Some(reason) => format!("{reason}; reset timeout"),
                    None => "setup or reset timeout".into(),
                });
                self.attempts
                    .push(std::mem::replace(&mut self.current, Attempt::new()));
                self.transition(Phase::Done, now);
            } else {
                self.fail(session, "input or scene timeout", now);
            }
        }
        match self.phase {
            Phase::Setup => {
                self.setup_frames += 1;
                if self.setup_frames >= 20
                    && session.settled()
                    && let Some(canvas) = session.canvas()
                {
                    self.center = canvas.center();
                    let mut viewport = session.viewport();
                    if matches!(self.request.case, Case::DensePan | Case::DenseWheel) {
                        viewport.zoom_at(4.0, self.center);
                        session.set_viewport(viewport);
                    }
                    self.origin = Some(viewport);
                    self.transition(Phase::Origin, now);
                }
            }
            Phase::Origin => {
                if let Some(rect) = bounds(session) {
                    let (matches, _, _) = session.measurement(rect);
                    if matches && session.settled() {
                        if self.bursts_started >= ATTEMPTS {
                            self.transition(Phase::Done, now);
                            return true;
                        }
                        self.current.initial_bounds = Some(array(rect));
                        self.initial_display = session.view().map(|x| x.0);
                        self.current.counter_interval.before_input =
                            CounterSample::read(session, self.offset(now));
                        self.input_frame = 0;
                        self.bursts_started += 1;
                        self.transition(Phase::Input, now);
                    }
                }
            }
            Phase::Input | Phase::Drain | Phase::Scene => {
                if let Some(rect) = bounds(session) {
                    if self.current.camera_paint_ns.is_none()
                        && Some(array(rect)) != self.current.initial_bounds
                    {
                        self.current.camera_paint_ns = Some(self.offset(now));
                    }
                    if self.phase == Phase::Drain && !scrolling {
                        self.current.final_bounds = Some(array(rect));
                        self.transition(Phase::Scene, now);
                    }
                    if self.phase == Phase::Scene {
                        if Some(array(rect)) != self.current.final_bounds {
                            self.fail(session, "camera changed after input drained", now);
                        } else if let Some((display, accepted)) = session.view() {
                            let (matches, layers, retained) = session.measurement(rect);
                            let (pending, lod) = session.request();
                            if Some(display) != self.initial_display {
                                self.fail(session, "display authority superseded", now);
                                return false;
                            } else if self.target.is_none() && (pending.is_some() || matches) {
                                self.target = Some(Identity {
                                    display,
                                    interest_generation: accepted,
                                    layers,
                                });
                            }
                            if let Some(target) = self.target {
                                let actual = Identity {
                                    display,
                                    interest_generation: accepted,
                                    layers,
                                };
                                let settled = session.settled() && pending.is_none();
                                match mismatch(target, actual, matches, settled) {
                                    None if self.current.camera_paint_ns.is_some() => {
                                        if let Some(mut summary) = session
                                            .summary(display, accepted, layers, lod, retained)
                                        {
                                            let endpoint =
                                                CounterSample::read(session, self.offset(now));
                                            self.current
                                                .counter_interval
                                                .finish(endpoint, self.target);
                                            if let Some(delta) =
                                                self.current.counter_interval.connection_delta
                                            {
                                                summary.encoded_bytes =
                                                    Some(delta.stream_read_bytes);
                                                summary.decode_ns =
                                                    Some(u128::from(delta.tile_decode_ns));
                                                summary.preparation_ns =
                                                    Some(u128::from(delta.cover_prepare_ns));
                                            }
                                            self.current.scene_paint_ns = Some(self.offset(now));
                                            self.current.scene = Some(summary);
                                            self.transition(Phase::Reset, now);
                                        } else {
                                            self.fail(
                                                session,
                                                "camera or accepted scene invariant",
                                                now,
                                            );
                                        }
                                    }
                                    Some("bounds" | "unsettled") => {}
                                    Some(reason) => {
                                        self.fail(session, &format!("superseded: {reason}"), now);
                                    }
                                    None => self.fail(
                                        session,
                                        "camera or accepted scene invariant",
                                        now,
                                    ),
                                }
                            }
                        }
                    }
                }
            }
            Phase::Reset => {
                if !self.reset_applied {
                    if let Some(origin) = self.origin {
                        session.set_viewport(origin);
                    }
                    self.phase_started = now;
                    self.reset_applied = true;
                }
                // Wait for a subsequent paint to request and accept the origin.
                if now > self.phase_started
                    && let Some(rect) = bounds(session)
                {
                    let (matches, _, _) = session.measurement(rect);
                    if reset_ready(
                        matches,
                        session.settled(),
                        Some(array(rect)) == self.current.initial_bounds,
                    ) {
                        self.current.reset_ns =
                            Some(now.duration_since(self.phase_started).as_nanos());
                        if self.warm && self.current.failure.is_none() {
                            self.warm = false;
                            self.warmup =
                                Some(std::mem::replace(&mut self.current, Attempt::new()));
                        } else {
                            if self.current.failure.is_none() {
                                self.successes += 1;
                            }
                            self.attempts
                                .push(std::mem::replace(&mut self.current, Attempt::new()));
                        }
                        self.current = Attempt::new();
                        self.target = None;
                        self.reset_applied = false;
                        if self.successes >= self.request.bursts || self.bursts_started >= ATTEMPTS
                        {
                            if self.successes >= self.request.bursts
                                && self.request.idle_ms.is_some()
                            {
                                self.transition(Phase::IdleReady, now);
                                self.begin_idle(session, scrolling, now);
                            } else {
                                self.transition(Phase::Done, now);
                            }
                        } else {
                            self.transition(Phase::Origin, now);
                        }
                    }
                }
            }
            Phase::IdleReady => self.begin_idle(session, scrolling, now),
            Phase::Idle | Phase::Done => {}
        }
        self.phase == Phase::Done
    }
    pub fn report(&self) -> serde_json::Value {
        let mut reasons = std::collections::BTreeMap::<&str, usize>::new();
        for attempt in &self.attempts {
            if let Some(reason) = attempt.failure.as_deref() {
                *reasons.entry(reason).or_default() += 1;
            }
        }
        let durations = |endpoint: fn(&Attempt) -> Option<u128>, last: bool| {
            let values: Vec<_> = self
                .attempts
                .iter()
                .filter_map(|a| {
                    endpoint(a)
                        .zip(if last {
                            a.last_input_ns
                        } else {
                            a.first_input_ns
                        })
                        .and_then(|(end, start)| end.checked_sub(start))
                })
                .collect();
            serde_json::json!({"count":values.len(),"missing":self.attempts.len()-values.len(),"p50_ns":rank(&values,50),"p95_ns":rank(&values,95)})
        };
        let counter_available = self
            .attempts
            .iter()
            .filter(|a| a.counter_interval.connection_delta.is_some())
            .count();
        let failed_counter_available = self
            .attempts
            .iter()
            .filter(|a| a.failure.is_some() && a.counter_interval.connection_delta.is_some())
            .count();
        let view_invalid = self
            .attempts
            .iter()
            .filter(|a| a.counter_interval.view_comparison != "accepted-target")
            .count();
        let semantics = serde_json::json!({
            "scene_paint":"all requested cover work retired at the same display and target interest generation; UI paint construction endpoint",
            "records":"distinct visible geometry records intersecting owned layer clips; identical source occurrences can collapse because the wire has no shape ordinal",
            "tile_requests_revision_total":"submitted TileQuery request count for the current stable revision, not bytes",
            "counter_interval":"connection-wide cumulative snapshots before input and at the success or failure endpoint; checked same-connection deltas include failed and superseded attempts",
            "stream_read_bytes":"successful proxy stream reads, including interleaved, partial, cancelled and stale traffic; excludes OS, SSH and TLS framing",
            "stream_written_bytes":"successful proxy stream writes under the same framing scope; not the serialized size of a submitted request",
            "tile_requests":"connection-wide submitted TileQuery count across live promotions",
            "decoded_tiles":"successfully decoded tile replies, including replies later dropped as stale; not installed tiles",
            "tile_decode_ns":"attempted correlated tile metadata/binary frame processing wall time, including JSON envelope, validation and failed attempts; excludes waiting for paired frames; cancelled metadata can contribute",
            "cover_prepare_ns":"UI-thread wall duration of changed-interest preparation after key derivation and tile completion/installation attempts; excludes no-op interest checks and request/response wait; not CPU or GPU execution time",
            "cache_hits":"demanded keys already resident at an interest change, not cache probes per frame",
            "scene_proxy_stream_read_bytes":"same connection-wide interval read delta, not tile-only encoded bytes",
            "retained_bytes":"total client retained bytes at the endpoint, including non-tile owners",
            "unavailable":"counter fields remain null without review-metrics or comparable snapshots; a measured zero is retained only from two observed snapshots",
            "view_comparison":"separate display and target-interest guard; an invalid view comparison preserves same-connection traffic deltas",
            "cancellation_count":"unavailable; cancellation and dropped traffic are included in stream counters but not separately classified",
            "harness_repaint":"active measurement waits request 32 ms repaints; explicit idle suppresses harness periodic repaints and requests only its absolute endpoint deadline",
            "idle_wakeups":"optional bounded interval after stable final reset and a 32 ms drain boundary for preceding harness timers; counts raw-input-hook frames and egui cumulative frames while Workstation processes its normal wakes; raw deltas exclude the start frame and include the endpoint frame, with no CPU or GPU execution claim; unavailable when idle_ms is absent",
            "idle_geometry":"exact canvas min/max and visible world bounds are retained at start/end; geometry changes restart the drain boundary and invalidate an active idle interval even when tile interest and input Events are unchanged",
            "warmup":"first successful burst is excluded from timing sample statistics but retained under warmup with its counter interval; failed warmup attempts remain in attempts",
            "source_partial":"source availability, independent of cover completion"
        });
        serde_json::json!({
            "schema":3,"mode":"measure","case":self.request.case,"target":self.request.bursts,
            "attempt_cap":ATTEMPTS,"bursts_started":self.bursts_started,
            "attempt_ceiling_reached":self.bursts_started >= ATTEMPTS,"successes":self.successes,
            "failures":self.attempts.len()-self.successes,"failure_reasons":reasons,"cancellation_count":null,
            "complete":self.successes==self.request.bursts && (self.request.idle_ms.is_none() || self.idle.available),
            "timing_complete":self.successes==self.request.bursts,
            "complete_means":"requested timing observations and any explicitly requested idle interval collected",
            "endpoint":"UI paint construction","metric_semantics":semantics,
            "counter_intervals":{"scope":"attempts, with successful warmup interval reported separately under warmup",
                "available":counter_available,"unavailable":self.attempts.len()-counter_available,
                "failed_available":failed_counter_available,"view_comparison_invalid":view_invalid},
            "layer_order":["die","core","rows","instances","pins","blockages","logical_connections","labels","density"],
            "input_sequence":if self.wheel() { "three +60 point wheel events" } else { "middle press, move +48,+24 points, release" },
            "reset_sequence":"restore origin viewport and wait for its accepted cover",
            "camera_from_first":durations(|a|a.camera_paint_ns,false),
            "scene_from_first":durations(|a|a.scene_paint_ns,false),"scene_from_last":durations(|a|a.scene_paint_ns,true),
            "warmup":self.warmup,"attempts":self.attempts,"idle":self.idle
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_view::{LeaseId, SessionId, ViewKey};

    fn identity() -> Identity {
        Identity {
            display: DisplayRequest {
                connection: 1,
                lease: LeaseId(2),
                generation: 3,
                key: ViewKey {
                    session: SessionId([4; 16]),
                    design: 5,
                    generation: 6,
                    epoch: 7,
                    revision: 8,
                },
            },
            interest_generation: 9,
            layers: [true; sc_view::request::LayerKind::COUNT],
        }
    }

    struct Fixture {
        canvas: Option<egui::Rect>,
        viewport: sc_render::Viewport,
        display: DisplayRequest,
        accepted: RequestId,
        pending: Option<RequestId>,
        settled: bool,
        matches: bool,
        layers: [bool; sc_view::request::LayerKind::COUNT],
        interest: Option<u64>,
        counters: Option<Counters>,
        authority_available: bool,
    }
    impl Fixture {
        fn new() -> Self {
            let id = identity();
            Self {
                canvas: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                viewport: sc_render::Viewport::physical(),
                display: id.display,
                accepted: RequestId(id.interest_generation),
                pending: None,
                settled: true,
                matches: true,
                layers: id.layers,
                interest: None,
                counters: None,
                authority_available: true,
            }
        }
    }
    impl View for Fixture {
        fn authority_available(&self) -> bool {
            self.authority_available
        }
        fn counters(&self) -> Option<Counters> {
            self.counters
        }
        fn canvas(&self) -> Option<egui::Rect> {
            self.canvas
        }
        fn viewport(&self) -> sc_render::Viewport {
            self.viewport
        }
        fn set_viewport(&mut self, viewport: sc_render::Viewport) {
            self.viewport = viewport;
        }
        fn settled(&self) -> bool {
            self.settled
        }
        fn view(&self) -> Option<(DisplayRequest, u64)> {
            Some((
                self.display,
                self.interest
                    .unwrap_or(self.pending.unwrap_or(self.accepted).0),
            ))
        }
        fn request(&self) -> (Option<RequestId>, Option<u8>) {
            (self.pending, Some(3))
        }
        fn measurement(
            &self,
            _: sc_render::Rect,
        ) -> (
            bool,
            [bool; sc_view::request::LayerKind::COUNT],
            Option<u64>,
        ) {
            (self.matches, self.layers, Some(123))
        }
        fn summary(
            &self,
            display: DisplayRequest,
            interest_generation: u64,
            layers: [bool; sc_view::request::LayerKind::COUNT],
            lod: Option<u8>,
            retained: Option<u64>,
        ) -> Option<SceneSummary> {
            Some(SceneSummary {
                connection: display.connection,
                lease: display.lease,
                generation: display.generation,
                key: display.key,
                interest_generation,
                layers,
                lod,
                records: 65_536,
                per_layer: [0, 0, 0, 65_536, 0, 0, 0, 0, 0, 0, 0, 0, 0],
                truncated: true,
                unavailable: false,
                complete: false,
                encoded_bytes: None,
                retained_bytes: retained,
                tile_requests: Some(2),
                source_partial: false,
                resource_incomplete: false,
                decode_ns: None,
                preparation_ns: None,
            })
        }
    }
    fn counter_sample(id: Identity, value: u64) -> CounterSample {
        CounterSample {
            at_ns: u128::from(value),
            connection: id.display.connection,
            lease: id.display.lease,
            generation: id.display.generation,
            key: id.display.key,
            interest_generation: id.interest_generation,
            layers: id.layers,
            totals: Counters {
                connection: id.display.connection,
                values: CounterValues {
                    stream_read_bytes: value * 10,
                    stream_written_bytes: value * 2,
                    tile_requests: value,
                    decoded_tiles: value,
                    tile_decode_ns: value * 3,
                    cover_prepare_ns: value * 4,
                    cache_hits: value * 5,
                },
            },
        }
    }

    #[test]
    fn counters_require_observation_and_keep_failed_same_connection_traffic() {
        let before = counter_sample(identity(), 10);
        let mut target = identity();
        target.interest_generation += 1;
        let after = counter_sample(target, 12);
        let mut interval = CounterInterval::new();
        interval.finish(None, Some(target));
        assert!(interval.connection_delta.is_none());
        assert!(
            interval
                .unavailable_reason
                .unwrap()
                .contains("snapshot unavailable")
        );
        interval.before_input = Some(before);
        interval.finish(Some(after), Some(target));
        let delta = interval.connection_delta.unwrap();
        assert_eq!(delta.stream_read_bytes, 20);
        assert_eq!(delta.stream_written_bytes, 4);
        assert_eq!(delta.tile_requests, 2);
        assert_eq!(delta.decoded_tiles, 2);
        assert_eq!(delta.tile_decode_ns, 6);
        assert_eq!(delta.cover_prepare_ns, 8);
        assert_eq!(delta.cache_hits, 10);
        assert_eq!(interval.view_comparison, "accepted-target");
        assert!(interval.unavailable_reason.is_none());
        let mut changed = target;
        changed.display.generation += 1;
        interval.finish(Some(counter_sample(changed, 13)), Some(target));
        assert_eq!(interval.view_comparison, "display-authority-changed");
        assert_eq!(interval.connection_delta.unwrap().stream_read_bytes, 30);
        interval.finish(Some(counter_sample(identity(), 14)), Some(target));
        assert_eq!(interval.view_comparison, "interest-generation");
        assert_eq!(interval.connection_delta.unwrap().tile_requests, 4);
    }

    #[test]
    fn counters_reject_connection_changes_and_decreases_instead_of_zero() {
        let mut interval = CounterInterval::new();
        interval.before_input = Some(counter_sample(identity(), 10));
        let mut changed = identity();
        changed.display.connection += 1;
        interval.finish(Some(counter_sample(changed, 12)), Some(identity()));
        assert!(interval.connection_delta.is_none());
        assert!(
            interval
                .unavailable_reason
                .unwrap()
                .contains("connection changed")
        );
        interval.finish(Some(counter_sample(identity(), 9)), Some(identity()));
        assert!(interval.connection_delta.is_none());
        assert_eq!(
            interval.unavailable_reason,
            Some("counter decreased or reset")
        );
        // An observed idle interval may have actual zero deltas.
        interval.finish(Some(counter_sample(identity(), 10)), Some(identity()));
        assert_eq!(interval.connection_delta.unwrap().stream_read_bytes, 0);
        assert!(interval.unavailable_reason.is_none());
        interval.finish(None, Some(identity()));
        assert!(interval.connection_delta.is_none());
        assert!(
            interval
                .unavailable_reason
                .unwrap()
                .contains("snapshot unavailable")
        );
    }
    #[test]
    fn saturated_counter_snapshots_remain_unavailable_instead_of_zero() {
        let mut saturated = counter_sample(identity(), 10);
        saturated.totals.values.stream_read_bytes = u64::MAX;
        let mut interval = CounterInterval::new();
        interval.before_input = Some(saturated);
        interval.finish(Some(saturated), Some(identity()));
        assert!(interval.connection_delta.is_none());
        assert!(interval.unavailable_reason.unwrap().contains("saturated"));
        assert_eq!(
            interval
                .before_input
                .unwrap()
                .totals
                .values
                .stream_read_bytes,
            u64::MAX
        );
    }

    #[test]
    fn requested_idle_follows_final_stable_reset_and_drain_before_completion() {
        let mut m = Measurement::new(
            Request::parse(
                r#"{"mode":"measure","case":"overview-wheel","bursts":1,"idle_ms":1000}"#,
            )
            .unwrap(),
        );
        let mut f = Fixture::new();
        let epoch = m.epoch;
        setup(&mut m, &mut f);
        wheel_to_scene(&mut m, &mut f, 30, 10);
        finish_reset(&mut m, &mut f, 40);
        m.advance_at(&mut f, false, at(epoch, 43));
        wheel_to_scene(&mut m, &mut f, 50, 11);
        finish_reset(&mut m, &mut f, 60);
        assert!(m.phase == Phase::IdleReady);
        assert_eq!(m.successes, 1);
        assert!(m.idle.start_ns.is_none());
        m.frames = FrameCounts {
            raw_input_frames: 40,
            egui_frames: 50,
        };
        assert!(!m.advance_at(&mut f, false, at(epoch, 94)));
        assert!(m.phase == Phase::Idle);
        assert_eq!(m.idle.start_ns, Some(94_000_000));
        m.frames = FrameCounts {
            raw_input_frames: 41,
            egui_frames: 51,
        };
        assert!(m.advance_at(&mut f, false, at(epoch, 1094)));
        let report = m.report();
        assert_eq!(report["complete"], true);
        assert_eq!(
            report["idle"]["raw_frame_delta_including_endpoint"]["raw_input_frames"],
            1
        );
        assert!(report["idle"]["counter_interval"]["connection_delta"].is_null());
    }

    fn idle_fixture() -> (Measurement, Fixture, Instant) {
        let mut measurement = Measurement::new(
            Request::parse(r#"{"mode":"measure","case":"overview-pan","bursts":1,"idle_ms":1000}"#)
                .unwrap(),
        );
        let mut fixture = Fixture::new();
        fixture.counters = Some(counter_sample(identity(), 10).totals);
        measurement.frames = FrameCounts {
            raw_input_frames: 100,
            egui_frames: 200,
        };
        let now = at(measurement.epoch, 10);
        measurement.transition(Phase::IdleReady, now);
        measurement.begin_idle(&fixture, false, now);
        assert!(measurement.phase == Phase::IdleReady);
        assert_eq!(
            measurement.next_repaint_after_at(at(now, 10)),
            Some(Duration::from_millis(22))
        );
        measurement.begin_idle(&fixture, false, at(now, 10));
        assert!(measurement.phase == Phase::IdleReady);
        let start = at(now, 32);
        measurement.begin_idle(&fixture, false, start);
        (measurement, fixture, start)
    }

    #[test]
    fn idle_rejects_canvas_or_visible_bounds_changes_with_same_interest_and_no_events() {
        for resize in [false, true] {
            let (mut m, mut f, start) = idle_fixture();
            let expected = current_identity(&f).unwrap();
            assert!(!m.user_input);
            if resize {
                f.canvas = Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(801.0, 600.0),
                ));
            } else {
                f.viewport.pan(egui::vec2(1.0, 0.0));
            }
            assert_eq!(
                mismatch(expected, current_identity(&f).unwrap(), true, f.settled),
                None
            );
            assert!(m.advance_at(&mut f, false, at(start, 1)));
            assert!(!m.idle.available);
            assert_eq!(m.idle.unavailable_reason, Some("bounds"));
            assert_ne!(m.idle.start_geometry, m.idle.end_geometry);
        }
    }

    #[test]
    fn idle_drain_restarts_on_canvas_or_visible_bounds_changes_without_events() {
        for resize in [false, true] {
            let (mut m, f, start) = idle_fixture();
            let mut f = f;
            m.transition(Phase::IdleReady, start);
            m.idle.start_ns = None;
            m.idle_arm_deadline = None;
            m.idle_arm_geometry = None;
            m.begin_idle(&f, false, start);
            if resize {
                f.canvas = Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(801.0, 600.0),
                ));
            } else {
                f.viewport.pan(egui::vec2(1.0, 0.0));
            }
            m.begin_idle(&f, false, at(start, 10));
            assert!(m.phase == Phase::IdleReady);
            assert_eq!(m.next_repaint_after_at(at(start, 10)), Some(HARNESS_POLL));
            m.begin_idle(&f, false, at(start, 32));
            assert!(m.phase == Phase::IdleReady);
            assert!(m.idle.start_ns.is_none());
            assert_eq!(
                m.next_repaint_after_at(at(start, 32)),
                Some(Duration::from_millis(10))
            );
            m.begin_idle(&f, false, at(start, 42));
            assert!(m.phase == Phase::Idle);
            assert_eq!(m.idle.start_geometry, IdleGeometry::read(&f));
        }
    }

    #[test]
    fn idle_requests_only_one_absolute_endpoint_and_reports_raw_frames() {
        let (mut m, mut f, start) = idle_fixture();
        assert!(m.phase == Phase::Idle);
        assert_eq!(
            m.next_repaint_after_at(start),
            Some(Duration::from_millis(1000))
        );
        assert_eq!(
            m.next_repaint_after_at(at(start, 400)),
            Some(Duration::from_millis(600))
        );
        m.frames = FrameCounts {
            raw_input_frames: 104,
            egui_frames: 205,
        };
        assert!(!m.advance_at(&mut f, false, at(start, 400)));
        assert_eq!(
            m.next_repaint_after_at(at(start, 999)),
            Some(Duration::from_millis(1))
        );
        assert!(!m.advance_at(&mut f, false, at(start, 999)));
        m.frames = FrameCounts {
            raw_input_frames: 107,
            egui_frames: 209,
        };
        f.counters = Some(counter_sample(identity(), 12).totals);
        assert!(m.advance_at(&mut f, false, at(start, 1000)));
        assert!(m.idle.available);
        assert_eq!(m.idle.elapsed_ns, Some(1_000_000_000));
        let delta = m.idle.raw_frame_delta_including_endpoint.unwrap();
        assert_eq!(delta.raw_input_frames, 7);
        assert_eq!(delta.egui_frames, 9);
        assert_eq!(
            m.idle
                .counter_interval
                .connection_delta
                .unwrap()
                .stream_read_bytes,
            20
        );
        assert_eq!(m.next_repaint_after_at(at(start, 1000)), None);
    }

    #[test]
    fn idle_rejects_authority_changes_expiry_and_input_without_waiting_for_deadline() {
        for case in 0..6 {
            let (mut m, mut f, start) = idle_fixture();
            let expected = match case {
                0 => {
                    f.display.generation += 1;
                    "generation"
                }
                1 => {
                    f.interest = Some(99);
                    "interest-generation"
                }
                2 => {
                    f.authority_available = false;
                    "inspection authority expired or disconnected during idle"
                }
                3 => {
                    f.settled = false;
                    "unsettled"
                }
                4 => {
                    m.user_input = true;
                    "input or scrolling interrupted idle"
                }
                _ => {
                    f.display.connection += 1;
                    "connection"
                }
            };
            assert!(m.advance_at(&mut f, false, at(start, 5)));
            assert!(!m.idle.available);
            assert_eq!(m.idle.unavailable_reason, Some(expected));
            assert_eq!(m.next_repaint_after_at(at(start, 5)), None);
        }
    }

    #[test]
    fn idle_waits_for_quiescence_and_reports_boundary_timeout_or_missing_session() {
        let (mut m, mut f, start) = idle_fixture();
        m.transition(Phase::IdleReady, start);
        m.idle.start_ns = None;
        m.user_input = true;
        m.begin_idle(&f, false, start);
        assert!(m.phase == Phase::IdleReady);
        assert!(m.idle.start_ns.is_none());
        m.user_input = false;
        m.begin_idle(&f, true, start);
        assert!(m.phase == Phase::IdleReady);
        m.begin_idle(&f, false, at(start, 1));
        assert!(m.phase == Phase::IdleReady);
        m.begin_idle(&f, false, at(start, 33));
        assert!(m.phase == Phase::Idle);
        m.finish_idle(
            None::<&Fixture>,
            at(start, 34),
            Some("session unavailable during idle"),
        );
        assert!(!m.idle.available);
        assert!(m.idle.end_scope.is_none());
        m.transition(Phase::IdleReady, start);
        assert!(m.advance_at(&mut f, false, at(start, 30_001)));
        assert_eq!(
            m.idle.unavailable_reason,
            Some("idle stable-boundary timeout")
        );
    }

    #[test]
    fn idle_counter_decrease_or_missing_deadline_is_an_explicit_failure() {
        let (mut m, mut f, start) = idle_fixture();
        m.frames.raw_input_frames -= 1;
        assert!(m.advance_at(&mut f, false, at(start, 1000)));
        assert!(!m.idle.available);
        assert_eq!(
            m.idle.unavailable_reason,
            Some("idle frame or timestamp counter decreased")
        );
        assert!(m.idle.raw_frame_delta_including_endpoint.is_none());
        let (mut m, mut f, start) = idle_fixture();
        m.idle_deadline = None;
        assert!(m.advance_at(&mut f, false, at(start, 1)));
        assert_eq!(
            m.idle.unavailable_reason,
            Some("idle endpoint deadline unavailable")
        );
    }

    #[test]
    fn idle_duration_is_explicit_and_bounded_by_measurement_deadline() {
        let absent =
            Request::parse(r#"{"mode":"measure","case":"overview-pan","bursts":1}"#).unwrap();
        let m = Measurement::new(absent);
        assert!(!m.idle.available);
        assert_eq!(
            m.idle.unavailable_reason,
            Some("idle interval not requested")
        );
        for duration in [
            "0",
            "30001",
            "18446744073709551615",
            "18446744073709551616",
            "-1",
            "1.5",
        ] {
            let input = format!(
                r#"{{"mode":"measure","case":"overview-pan","bursts":1,"idle_ms":{duration}}}"#
            );
            assert!(
                Request::parse(&input).is_err(),
                "accepted idle duration {duration}"
            );
        }
        assert!(
            Request::parse(
                r#"{"mode":"measure","case":"overview-pan","bursts":1,"idle_ms":30000}"#
            )
            .is_ok()
        );
    }

    fn at(epoch: Instant, millis: u64) -> Instant {
        epoch + Duration::from_millis(millis)
    }
    fn setup(m: &mut Measurement, f: &mut Fixture) {
        let epoch = m.epoch;
        for tick in 1..=20 {
            m.advance_at(f, false, at(epoch, tick));
        }
        m.advance_at(f, false, at(epoch, 21));
        assert!(m.phase == Phase::Input);
    }
    fn wheel_to_scene(m: &mut Measurement, f: &mut Fixture, start: u64, request: u64) {
        let mut raw = egui::RawInput::default();
        let epoch = m.epoch;
        for tick in start..start + 3 {
            m.input_at(&mut raw, at(epoch, tick));
            f.viewport.pan(egui::vec2(1.0, 0.0));
            f.matches = false;
            m.advance_at(f, true, at(epoch, tick));
        }
        assert!(m.phase == Phase::Drain);
        assert!(m.current.final_bounds.is_none());
        f.matches = true;
        f.settled = true; // An intermediate settled wheel frame is not the final target.
        m.advance_at(f, true, at(epoch, start + 3));
        assert!(m.current.final_bounds.is_none());
        f.pending = Some(RequestId(request));
        f.matches = true;
        f.settled = false;
        m.advance_at(f, false, at(epoch, start + 4));
        assert!(m.phase == Phase::Scene);
        assert!(m.current.scene_paint_ns.is_none());
        f.pending = None;
        f.settled = true;
        f.accepted = RequestId(request);
        m.advance_at(f, false, at(epoch, start + 5));
        assert!(m.phase == Phase::Reset);
    }
    fn finish_reset(m: &mut Measurement, f: &mut Fixture, start: u64) {
        let epoch = m.epoch;
        f.matches = false;
        m.advance_at(f, false, at(epoch, start));
        m.advance_at(f, false, at(epoch, start + 1));
        assert!(m.phase == Phase::Reset);
        let mut raw = egui::RawInput::default();
        m.input_at(&mut raw, at(epoch, start + 1));
        assert_eq!(raw.events, []);
        f.matches = true;
        m.advance_at(f, false, at(epoch, start + 2));
    }

    #[test]
    fn wheel_lifecycle_keeps_truncated_warm_and_sample() {
        let mut m = Measurement::new(
            Request::parse(r#"{"mode":"measure","case":"overview-wheel","bursts":1}"#).unwrap(),
        );
        let mut f = Fixture::new();
        let epoch = m.epoch;
        setup(&mut m, &mut f);
        wheel_to_scene(&mut m, &mut f, 30, 10);
        finish_reset(&mut m, &mut f, 40);
        assert!(!m.warm);
        m.advance_at(&mut f, false, at(epoch, 43));
        wheel_to_scene(&mut m, &mut f, 50, 11);
        finish_reset(&mut m, &mut f, 60);
        assert!(m.phase == Phase::Done);
        let report = m.report();
        assert_eq!(report["successes"], 1);
        assert_eq!(report["scene_from_first"]["count"], 1);
        assert_eq!(report["scene_from_last"]["p50_ns"], 3_000_000);
        assert_eq!(report["attempts"][0]["camera_paint_ns"], 50_000_000);
        assert_eq!(report["attempts"][0]["scene_paint_ns"], 55_000_000);
        assert_eq!(report["attempts"][0]["scene"]["truncated"], true);
        assert_eq!(report["attempts"][0]["scene"]["complete"], false);
        assert_eq!(report["attempts"][0]["scene"]["records"], 65_536);
        assert_eq!(report["attempts"][0]["scene"]["lod"], 3);
        assert_eq!(report["attempts"][0]["scene"]["per_layer"][3], 65_536);
        assert!(report["attempts"][0]["scene"]["proxy_stream_read_bytes"].is_null());
        assert!(report["attempts"][0]["scene"]["tile_decode_wall_ns"].is_null());
        assert!(report["attempts"][0]["scene"]["cover_prepare_wall_ns"].is_null());
        assert_eq!(report["counter_intervals"]["available"], 0);
        assert_eq!(report["counter_intervals"]["unavailable"], 1);
        assert_eq!(report["warmup"]["scene"]["interest_generation"], 10);
    }

    #[test]
    fn authority_change_after_target_does_not_promote() {
        let mut m = Measurement::new(
            Request::parse(r#"{"mode":"measure","case":"overview-wheel","bursts":1}"#).unwrap(),
        );
        let mut f = Fixture::new();
        f.counters = Some(counter_sample(identity(), 10).totals);
        let epoch = m.epoch;
        setup(&mut m, &mut f);
        let mut raw = egui::RawInput::default();
        for tick in 30..33 {
            m.input_at(&mut raw, at(epoch, tick));
            f.viewport.pan(egui::vec2(1.0, 0.0));
            m.advance_at(&mut f, true, at(epoch, tick));
        }
        f.pending = Some(RequestId(10));
        f.settled = false;
        m.advance_at(&mut f, false, at(epoch, 33));
        assert!(m.target.is_some());
        f.display.generation += 1;
        f.counters = Some(counter_sample(identity(), 13).totals);
        f.pending = None;
        f.settled = true;
        f.accepted = RequestId(10);
        m.advance_at(&mut f, false, at(epoch, 34));
        assert!(m.phase == Phase::Reset);
        assert_eq!(
            m.current.failure.as_deref(),
            Some("display authority superseded")
        );
        assert!(m.current.scene_paint_ns.is_none());
        assert_eq!(
            m.current.counter_interval.view_comparison,
            "display-authority-changed"
        );
        assert_eq!(
            m.current
                .counter_interval
                .connection_delta
                .unwrap()
                .stream_read_bytes,
            30
        );
    }

    #[test]
    fn tile_retirement_does_not_complete_or_supersede_a_cover_interest() {
        let mut m = Measurement::new(
            Request::parse(r#"{"mode":"measure","case":"overview-wheel","bursts":1}"#).unwrap(),
        );
        let mut f = Fixture::new();
        f.counters = Some(counter_sample(identity(), 10).totals);
        let epoch = m.epoch;
        setup(&mut m, &mut f);
        let mut raw = egui::RawInput::default();
        for tick in 30..33 {
            m.input_at(&mut raw, at(epoch, tick));
            f.viewport.pan(egui::vec2(1.0, 0.0));
            m.advance_at(&mut f, true, at(epoch, tick));
        }
        f.interest = Some(42);
        f.pending = Some(RequestId(100));
        f.settled = false;
        m.advance_at(&mut f, false, at(epoch, 33));
        // One response retired, but queued regions still need work.
        f.pending = None;
        f.accepted = RequestId(100);
        m.advance_at(&mut f, false, at(epoch, 34));
        assert!(m.current.scene_paint_ns.is_none());
        assert!(m.current.failure.is_none());
        f.pending = Some(RequestId(101));
        m.advance_at(&mut f, false, at(epoch, 35));
        assert!(m.current.failure.is_none());
        f.pending = None;
        f.accepted = RequestId(101);
        f.settled = true;
        f.counters = Some(counter_sample(identity(), 12).totals);
        m.advance_at(&mut f, false, at(epoch, 36));
        assert!(m.phase == Phase::Reset);
        assert_eq!(m.current.scene_paint_ns, Some(36_000_000));
        assert_eq!(m.current.scene.as_ref().unwrap().interest_generation, 42);
        let summary = m.current.scene.as_ref().unwrap();
        assert_eq!(summary.encoded_bytes, Some(20));
        assert_eq!(summary.decode_ns, Some(6));
        assert_eq!(summary.preparation_ns, Some(8));
        let evidence = serde_json::to_value(&m.current).unwrap();
        assert_eq!(evidence["scene"]["proxy_stream_read_bytes"], 20);
        assert_eq!(evidence["scene"]["tile_decode_wall_ns"], 6);
        assert_eq!(evidence["scene"]["cover_prepare_wall_ns"], 8);
        assert_eq!(
            evidence["counter_interval"]["connection_delta"]["decoded_tiles"],
            2
        );
        assert_eq!(
            evidence["counter_interval"]["before_input"]["at_ns"],
            21_000_000
        );
        assert_eq!(
            evidence["counter_interval"]["endpoint"]["at_ns"],
            36_000_000
        );
        assert_eq!(
            m.current.counter_interval.view_comparison,
            "accepted-target"
        );
    }

    #[test]
    fn old_accepted_request_never_becomes_scene_endpoint() {
        let mut m = Measurement::new(
            Request::parse(r#"{"mode":"measure","case":"overview-wheel","bursts":1}"#).unwrap(),
        );
        let mut f = Fixture::new();
        let epoch = m.epoch;
        setup(&mut m, &mut f);
        let mut raw = egui::RawInput::default();
        for tick in 30..33 {
            m.input_at(&mut raw, at(epoch, tick));
            f.viewport.pan(egui::vec2(1.0, 0.0));
            m.advance_at(&mut f, true, at(epoch, tick));
        }
        f.pending = Some(RequestId(10));
        f.settled = false;
        m.advance_at(&mut f, false, at(epoch, 33));
        f.pending = None;
        f.settled = true; // Request 9 remains displayed, not the target 10.
        m.advance_at(&mut f, false, at(epoch, 34));
        assert_eq!(
            m.current.failure.as_deref(),
            Some("superseded: interest-generation")
        );
        assert!(m.current.scene_paint_ns.is_none());
    }

    #[test]
    fn failed_warm_retries_until_success_or_ceiling() {
        let mut m = Measurement::new(
            Request::parse(r#"{"mode":"measure","case":"overview-wheel","bursts":1}"#).unwrap(),
        );
        let mut f = Fixture::new();
        let epoch = m.epoch;
        setup(&mut m, &mut f);
        m.fail(&f, "warm failure", at(epoch, 25));
        finish_reset(&mut m, &mut f, 26);
        assert!(m.warm);
        assert_eq!(m.attempts.len(), 1);
        m.advance_at(&mut f, false, at(epoch, 29));
        assert!(m.phase == Phase::Input);
        wheel_to_scene(&mut m, &mut f, 30, 10);
        finish_reset(&mut m, &mut f, 40);
        assert!(!m.warm);
        assert_eq!(m.successes, 0);
        assert_eq!(m.attempts.len(), 1);
        m.advance_at(&mut f, false, at(epoch, 43));
        assert!(m.phase == Phase::Input);
        // A separate case reaches its ceiling while every warm attempt fails.
        let mut m = Measurement::new(
            Request::parse(r#"{"mode":"measure","case":"overview-wheel","bursts":1}"#).unwrap(),
        );
        let mut f = Fixture::new();
        let epoch = m.epoch;
        setup(&mut m, &mut f);
        m.fail(&f, "warm failure", at(epoch, 25));
        finish_reset(&mut m, &mut f, 26);
        m.advance_at(&mut f, false, at(epoch, 29));
        m.bursts_started = ATTEMPTS;
        m.fail(&f, "last warm failure", at(epoch, 30));
        finish_reset(&mut m, &mut f, 31);
        assert!(m.phase == Phase::Done);
        assert!(m.warm);
        assert_eq!(m.report()["attempt_ceiling_reached"], true);
        assert_eq!(m.report()["failures"], 2);
    }

    #[test]
    fn closed_request_and_bounds() {
        assert!(Request::parse(r#"{"mode":"measure","case":"overview-pan","bursts":100}"#).is_ok());
        for input in [
            r#"{"mode":"other","case":"overview-pan","bursts":1}"#,
            r#"{"mode":"measure","case":"other","bursts":1}"#,
            r#"{"mode":"measure","case":"overview-pan","bursts":0}"#,
            r#"{"mode":"measure","case":"overview-pan","bursts":101}"#,
            r#"{"mode":"measure","case":"overview-pan","bursts":1,"attempts":129}"#,
        ] {
            assert!(Request::parse(input).is_err(), "accepted {input}");
        }
        assert_eq!(ATTEMPTS, 128);
    }
    #[test]
    fn identity_rejects_each_stale_field() {
        let expected = identity();
        assert_eq!(mismatch(expected, expected, true, true), None);
        assert_eq!(mismatch(expected, expected, false, true), Some("bounds"));
        assert_eq!(mismatch(expected, expected, true, false), Some("unsettled"));
        let mut other = expected;
        other.layers[0] = false;
        assert_eq!(mismatch(expected, other, true, true), Some("layers"));
        other = expected;
        other.display.connection += 1;
        assert_eq!(mismatch(expected, other, true, true), Some("connection"));
        other = expected;
        other.display.lease = LeaseId(99);
        assert_eq!(mismatch(expected, other, true, true), Some("lease"));
        other = expected;
        other.display.generation += 1;
        assert_eq!(mismatch(expected, other, true, true), Some("generation"));
        other = expected;
        other.display.key.epoch += 1;
        assert_eq!(mismatch(expected, other, true, true), Some("key"));
        other = expected;
        other.interest_generation = 10;
        assert_eq!(
            mismatch(expected, other, true, true),
            Some("interest-generation")
        );
    }
    #[test]
    fn nearest_rank_uses_individual_odd_samples() {
        assert_eq!(rank(&[], 50), None);
        assert_eq!(rank(&[9, 1, 5, 2, 8], 50), Some(5));
        assert_eq!(rank(&[9, 1, 5, 2, 8], 95), Some(9));
    }
    #[test]
    fn input_dispatch_is_bounded_and_waits_for_settlement() {
        let request =
            Request::parse(r#"{"mode":"measure","case":"overview-pan","bursts":1}"#).unwrap();
        let mut measure = Measurement::new(request);
        let mut raw = egui::RawInput::default();
        measure.input(&mut raw);
        assert_eq!(raw.events, []);
        measure.phase = Phase::Input;
        for _ in 0..3 {
            measure.input(&mut raw);
        }
        assert_eq!(raw.events.len(), 4);
        assert!(measure.phase == Phase::Drain);
        for phase in [Phase::Drain, Phase::Scene, Phase::Reset, Phase::Origin] {
            measure.phase = phase;
            measure.input(&mut raw);
            assert_eq!(raw.events.len(), 4);
        }
        assert!(!reset_ready(false, true, true));
        assert!(!reset_ready(true, false, true));
        assert!(!reset_ready(true, true, false));
        assert!(reset_ready(true, true, true));
        assert!(measure.current.first_input_ns <= measure.current.last_input_ns);
    }
    #[test]
    fn report_retains_failures_and_missing_endpoints() {
        let request =
            Request::parse(r#"{"mode":"measure","case":"dense-wheel","bursts":2}"#).unwrap();
        let mut measure = Measurement::new(request);
        let mut good = Attempt::new();
        good.first_input_ns = Some(10);
        good.last_input_ns = Some(12);
        good.camera_paint_ns = Some(20);
        good.scene_paint_ns = Some(40);
        let mut failed = Attempt::new();
        failed.failure = Some("superseded: request".into());
        failed.first_input_ns = Some(50);
        measure.attempts = vec![good, failed];
        measure.successes = 1;
        let report = measure.report();
        assert_eq!(report["complete"], false);
        assert_eq!(report["failures"], 1);
        assert_eq!(report["scene_from_first"]["p95_ns"], 30);
        assert_eq!(report["scene_from_last"]["p50_ns"], 28);
        assert_eq!(report["scene_from_first"]["missing"], 1);
        assert_eq!(report["attempts"][1]["failure"], "superseded: request");
        assert_eq!(report["failure_reasons"]["superseded: request"], 1);
    }
    #[test]
    fn truncated_scene_remains_incomplete_in_report() {
        let request =
            Request::parse(r#"{"mode":"measure","case":"overview-wheel","bursts":1}"#).unwrap();
        let mut measure = Measurement::new(request);
        let identity = identity();
        let mut attempt = Attempt::new();
        attempt.failure = Some("truncated scene".into());
        attempt.scene = Some(SceneSummary {
            connection: identity.display.connection,
            lease: identity.display.lease,
            generation: identity.display.generation,
            key: identity.display.key,
            interest_generation: identity.interest_generation,
            layers: identity.layers,
            lod: Some(3),
            records: 65_536,
            per_layer: [0; sc_view::request::LayerKind::COUNT],
            truncated: true,
            unavailable: true,
            complete: false,
            encoded_bytes: None,
            retained_bytes: Some(123),
            tile_requests: Some(2),
            source_partial: false,
            resource_incomplete: false,
            decode_ns: None,
            preparation_ns: None,
        });
        measure.attempts.push(attempt);
        let report = measure.report();
        assert_eq!(report["complete"], false);
        assert_eq!(report["attempts"][0]["scene"]["truncated"], true);
        assert_eq!(report["attempts"][0]["scene"]["complete"], false);
        assert_eq!(report["attempts"][0]["scene"]["unavailable"], true);
        assert_eq!(report["attempts"][0]["scene"]["retained_bytes"], 123);
    }
}
