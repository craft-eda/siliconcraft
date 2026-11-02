#![allow(
    clippy::disallowed_methods,
    reason = "bounded same-process measurement only"
)]
use std::time::{Duration, Instant};

use sc_view::{RequestId, client::DisplayRequest};
use serde::{Deserialize, Serialize};

const ATTEMPTS: usize = 128;
const TIMEOUT: Duration = Duration::from_secs(30);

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
        Ok(request)
    }
}

#[derive(Clone, Copy)]
struct Identity {
    display: DisplayRequest,
    request: RequestId,
    layers: [bool; 9],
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
    } else if expected.request != actual.request {
        Some("request")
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

#[derive(Serialize)]
struct SceneSummary {
    connection: u64,
    lease: sc_view::LeaseId,
    generation: u64,
    key: sc_view::ViewKey,
    request: RequestId,
    layers: [bool; 9],
    lod: Option<u8>,
    records: usize,
    // Order matches the fixed request layer selector in Session.
    per_layer: [usize; 9],
    truncated: bool,
    unavailable: bool,
    complete: bool,
    encoded_bytes: Option<u64>,
    retained_bytes: Option<u64>,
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
    Done,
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
    attempts: Vec<Attempt>,
    successes: usize,
    setup_frames: usize,
    reset_applied: bool,
}

fn bounds(session: &sc_ui::Session) -> Option<sc_render::Rect> {
    session
        .canvas
        .map(|canvas| session.viewport.visible_bounds(canvas))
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
            attempts: Vec::with_capacity(ATTEMPTS),
            successes: 0,
            setup_frames: 0,
            reset_applied: false,
        }
    }
    fn transition(&mut self, phase: Phase, now: Instant) {
        self.phase = phase;
        self.phase_started = now;
    }
    fn offset(&self, now: Instant) -> u128 {
        now.duration_since(self.epoch).as_nanos()
    }
    fn wheel(&self) -> bool {
        matches!(self.request.case, Case::OverviewWheel | Case::DenseWheel)
    }
    pub fn input(&mut self, input: &mut egui::RawInput) {
        if self.phase != Phase::Input {
            return;
        }
        let now = Instant::now();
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
    fn fail(&mut self, reason: &str, now: Instant) {
        self.current.failure = Some(reason.to_owned());
        self.transition(Phase::Reset, now);
    }
    #[allow(
        clippy::too_many_lines,
        reason = "ordered measurement lifecycle at the post-paint boundary"
    )]
    pub fn after_paint(&mut self, app: &mut sc_ui::Workstation, ctx: &egui::Context) -> bool {
        let now = Instant::now();
        let Some(session) = app.local_for_review() else {
            if now.duration_since(self.phase_started) > TIMEOUT {
                self.current.failure = Some("session setup timeout".into());
                self.attempts
                    .push(std::mem::replace(&mut self.current, Attempt::new()));
                self.transition(Phase::Done, now);
                return true;
            }
            return false;
        };
        if self.phase != Phase::Done && now.duration_since(self.phase_started) > TIMEOUT {
            if matches!(self.phase, Phase::Setup | Phase::Origin | Phase::Reset) {
                self.current.failure = Some("setup or reset timeout".into());
                self.attempts
                    .push(std::mem::replace(&mut self.current, Attempt::new()));
                self.transition(Phase::Done, now);
            } else {
                self.fail("input or scene timeout", now);
            }
        }
        match self.phase {
            Phase::Setup => {
                self.setup_frames += 1;
                if self.setup_frames >= 20
                    && session.review_view_settled()
                    && let Some(canvas) = session.canvas
                {
                    self.center = canvas.center();
                    if matches!(self.request.case, Case::DensePan | Case::DenseWheel) {
                        session.viewport.zoom_at(4.0, self.center);
                    }
                    self.origin = Some(session.viewport);
                    self.transition(Phase::Origin, now);
                }
            }
            Phase::Origin => {
                if let Some(rect) = bounds(session) {
                    let (matches, _, _) = session.review_measurement(rect);
                    if matches && session.review_view_settled() {
                        self.current.initial_bounds = Some(array(rect));
                        self.initial_display = session.review_view().map(|x| x.0);
                        self.input_frame = 0;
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
                    if self.phase == Phase::Drain
                        && !ctx.input(|i| {
                            i.is_scrolling() || i.smooth_scroll_delta != egui::Vec2::ZERO
                        })
                    {
                        self.current.final_bounds = Some(array(rect));
                        self.transition(Phase::Scene, now);
                    }
                    if self.phase == Phase::Scene {
                        if Some(array(rect)) != self.current.final_bounds {
                            self.fail("camera changed after input drained", now);
                        } else if let Some((display, accepted)) = session.review_view() {
                            let (matches, layers, retained) = session.review_measurement(rect);
                            let (_, _, pending, lod) = session.review_view_request();
                            if Some(display) != self.initial_display {
                                self.fail("display authority superseded", now);
                            } else if self.target.is_none() && (pending.is_some() || matches) {
                                self.target = Some(Identity {
                                    display,
                                    request: pending.unwrap_or(accepted),
                                    layers,
                                });
                            }
                            if let Some(target) = self.target {
                                let actual = Identity {
                                    display,
                                    request: pending.unwrap_or(accepted),
                                    layers,
                                };
                                let settled = session.review_view_settled() && pending.is_none();
                                match mismatch(target, actual, matches, settled) {
                                    None if self.current.camera_paint_ns.is_some()
                                        && lod == Some(3)
                                        && session.scene.as_ref().is_some_and(|scene| {
                                            scene.key() == display.key
                                                && scene.records().len() <= 65_536
                                        }) =>
                                    {
                                        self.current.scene_paint_ns = Some(self.offset(now));
                                        if let Some(scene) = &session.scene {
                                            let mut counts = [0; 9];
                                            for record in scene.records() {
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
                                                };
                                                counts[index] += 1;
                                            }
                                            self.current.scene = Some(SceneSummary {
                                                connection: display.connection,
                                                lease: display.lease,
                                                generation: display.generation,
                                                key: display.key,
                                                request: accepted,
                                                layers,
                                                lod,
                                                records: scene.records().len(),
                                                per_layer: counts,
                                                truncated: scene.metadata().truncated,
                                                unavailable: !scene
                                                    .metadata()
                                                    .data
                                                    .unavailable_layers
                                                    .is_empty(),
                                                complete: !scene.metadata().truncated
                                                    && scene
                                                        .metadata()
                                                        .data
                                                        .unavailable_layers
                                                        .is_empty(),
                                                encoded_bytes: None,
                                                retained_bytes: retained,
                                            });
                                            if scene.metadata().truncated {
                                                self.current.failure =
                                                    Some("truncated scene".into());
                                            }
                                        }
                                        self.transition(Phase::Reset, now);
                                    }
                                    Some("bounds" | "unsettled") => {}
                                    Some(reason) => {
                                        self.fail(&format!("superseded: {reason}"), now);
                                    }
                                    None => self.fail("camera or accepted scene invariant", now),
                                }
                            }
                        }
                    }
                }
            }
            Phase::Reset => {
                if !self.reset_applied {
                    if let Some(origin) = self.origin {
                        session.viewport = origin;
                    }
                    self.phase_started = now;
                    self.reset_applied = true;
                }
                // Wait for a subsequent paint to request and accept the origin.
                if now > self.phase_started
                    && let Some(rect) = bounds(session)
                {
                    let (matches, _, _) = session.review_measurement(rect);
                    if reset_ready(
                        matches,
                        session.review_view_settled(),
                        Some(array(rect)) == self.current.initial_bounds,
                    ) {
                        self.current.reset_ns =
                            Some(now.duration_since(self.phase_started).as_nanos());
                        if self.warm && self.current.failure.is_none() {
                            self.warm = false;
                        } else {
                            self.warm = false;
                            if self.current.failure.is_none() {
                                self.successes += 1;
                            }
                            self.attempts
                                .push(std::mem::replace(&mut self.current, Attempt::new()));
                        }
                        self.current = Attempt::new();
                        self.target = None;
                        self.reset_applied = false;
                        if self.successes >= self.request.bursts || self.attempts.len() >= ATTEMPTS
                        {
                            self.transition(Phase::Done, now);
                        } else {
                            self.transition(Phase::Origin, now);
                        }
                    }
                }
            }
            Phase::Done => {}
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
        serde_json::json!({"mode":"measure","case":self.request.case,"target":self.request.bursts,"attempt_cap":ATTEMPTS,"attempt_ceiling_reached":self.attempts.len() >= ATTEMPTS,"successes":self.successes,"failures":self.attempts.len()-self.successes,"failure_reasons":reasons,"cancellation_count":null,"complete":self.successes==self.request.bursts,"endpoint":"UI paint construction","layer_order":["die","core","rows","instances","pins","blockages","logical_connections","labels","density"],"input_sequence":if self.wheel() { "three +60 point wheel events" } else { "middle press, move +48,+24 points, release" },"reset_sequence":"restore origin viewport and wait for its accepted scene","camera_from_first":durations(|a|a.camera_paint_ns,false),"scene_from_first":durations(|a|a.scene_paint_ns,false),"scene_from_last":durations(|a|a.scene_paint_ns,true),"attempts":self.attempts})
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
            request: RequestId(9),
            layers: [true; 9],
        }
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
        other.request = RequestId(10);
        assert_eq!(mismatch(expected, other, true, true), Some("request"));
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
            request: identity.request,
            layers: identity.layers,
            lod: Some(3),
            records: 65_536,
            per_layer: [0; 9],
            truncated: true,
            unavailable: true,
            complete: false,
            encoded_bytes: None,
            retained_bytes: Some(123),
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
