//! Maintained live acceptance. The second client and decoding stay off the UI thread.
#![allow(
    clippy::disallowed_methods,
    reason = "native acceptance deadlines bound runtime, never design results"
)]
use sc_view::{
    ObjectId, ObjectKind, ObjectRef, RequestId, ViewKey,
    client::{Client, ClientEvent, LocalTarget, ViewReply},
    limits::Limits,
    request::{
        AcquireLatest, CommandRequest, LayerKind, PropertiesQuery, ReleaseLease, Request, TileQuery,
    },
    response::{CommandOutcome, CommandReportAvailability, PropertyPage},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
pub type Completion = Arc<std::sync::Mutex<Option<JoinHandle<Result<Value, String>>>>>;
pub enum Action {
    Center(ViewKey),
    Current(ViewKey),
    Constraints(ViewKey),
}
struct Observation {
    key: ViewKey,
    geometry: BTreeMap<ObjectId, [i32; 4]>,
    properties: PropertyPage,
    terminal: Value,
}
pub struct LiveProbe {
    actions: Option<SyncSender<Action>>,
    replies: Option<Receiver<Result<Observation, String>>>,
    stop: Arc<AtomicBool>,
    completion: Completion,
    phase: u8,
    before: BTreeMap<ObjectId, [i32; 4]>,
    previous: Option<ObjectRef>,
    frozen: Option<sc_render::Scene>,
    expected: Option<Observation>,
    terminals: Vec<Value>,
    paused_key: Option<ViewKey>,
    paused_acquires: u64,
    latest: Option<ViewKey>,
    metadata: Option<Value>,
    state: String,
}
impl Drop for LiveProbe {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}
fn require(ok: bool, message: &str) -> Result<(), String> {
    if ok {
        Ok(())
    } else {
        Err(format!("Live acceptance failed: {message}"))
    }
}
pub fn wait(client: &mut Client, id: RequestId) -> Result<ViewReply, String> {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        for event in client.poll() {
            match event {
                ClientEvent::Response { request, reply } if request == id => {
                    return reply.map_err(|e| e.to_string());
                }
                ClientEvent::Disconnected(error) => return Err(error.to_string()),
                ClientEvent::Response { .. } => {}
            }
        }
        if Instant::now() >= deadline {
            return Err(format!("Live driver timed out waiting for {id:?}"));
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}
fn command(
    client: &mut Client,
    key: ViewKey,
    name: &str,
    params: Value,
) -> Result<(ViewKey, Value), String> {
    let id = client
        .submit(&Request::CommandRequest(CommandRequest {
            expected: key,
            registry_id: name.into(),
            params,
            knob_overrides: BTreeMap::new(),
        }))
        .map_err(|e| e.to_string())?;
    let ViewReply::Command(result) = wait(client, id)? else {
        return Err("Missing command terminal".into());
    };
    let report = result.decode_report().map_err(|e| e.to_string())?;
    let CommandReportAvailability::Available { data } = report else {
        return Err("Command report unavailable".into());
    };
    require(
        result.outcome == CommandOutcome::Accepted,
        &format!("{name} rejected: {:?}", data.diagnostics),
    )?;
    Ok((
        result.key.ok_or("Accepted command omitted current key")?,
        json!({"request":id,"command":name,"key":result.key,"outcome":result.outcome,"recovery":result.recovery,"report":data}),
    ))
}
fn observe(client: &mut Client, key: ViewKey, terminal: Value) -> Result<Observation, String> {
    let deadline = Instant::now() + Duration::from_secs(10);
    let lease = loop {
        let id = client
            .submit(&Request::AcquireLatest(AcquireLatest {}))
            .map_err(|e| e.to_string())?;
        match wait(client, id)? {
            ViewReply::Lease(lease) => {
                if lease.key == key {
                    break (*lease).clone();
                }
                let id = client
                    .submit(&Request::ReleaseLease(ReleaseLease {
                        lease: lease.lease,
                        key: lease.key,
                    }))
                    .map_err(|e| e.to_string())?;
                wait(client, id)?;
            }
            _ => return Err("Missing driver lease".into()),
        }
        require(
            Instant::now() < deadline,
            "publication did not reach accepted key",
        )?;
        std::thread::sleep(Duration::from_millis(200));
    };
    let token = client.begin_view(lease.clone());
    let query = Request::TileQuery(TileQuery {
        lease: lease.lease,
        key,
        rect: sc_core::geom::Rect {
            lo: sc_core::geom::Point {
                x: i32::MIN,
                y: i32::MIN,
            },
            hi: sc_core::geom::Point {
                x: i32::MAX,
                y: i32::MAX,
            },
        },
        lod: 3,
        layers: vec![LayerKind::Instances],
        max_records: 65536,
    });
    let id = client
        .submit_view(&token, &query)
        .map_err(|e| e.to_string())?;
    let ViewReply::Tile(tile) = wait(client, id)? else {
        return Err("Missing driver geometry".into());
    };
    require(!tile.metadata.truncated, "driver geometry truncated")?;
    let geometry = tile
        .records
        .iter()
        .filter_map(|record| record.object.map(|object| (object, record.coordinates)))
        .collect::<BTreeMap<_, _>>();
    let object = *geometry.keys().next().ok_or("No source instances")?;
    let id = client
        .submit_view(
            &token,
            &Request::PropertiesQuery(PropertiesQuery {
                lease: lease.lease,
                key,
                object,
                limit: 256,
                cursor: None,
            }),
        )
        .map_err(|e| e.to_string())?;
    let ViewReply::Properties(properties) = wait(client, id)? else {
        return Err("Missing driver properties".into());
    };
    let properties = properties.data.clone();
    let id = client
        .submit(&Request::ReleaseLease(ReleaseLease {
            lease: lease.lease,
            key,
        }))
        .map_err(|e| e.to_string())?;
    wait(client, id)?;
    Ok(Observation {
        key,
        geometry,
        properties,
        terminal,
    })
}
fn run(
    target: LocalTarget,
    limits: &Limits,
    work: &Path,
    actions: &Receiver<Action>,
    replies: &SyncSender<Result<Observation, String>>,
    stop: &AtomicBool,
) -> Result<Value, String> {
    let mut client = Client::connect_local(target, limits.clone()).map_err(|e| e.to_string())?;
    let shutdown = client
        .take_shutdown()
        .ok_or("Missing driver completion owner")?;
    let result: Result<Value, String> = (|| {
        let ViewReply::Hello(hello) = wait(&mut client, RequestId(1))? else {
            return Err("Missing driver hello".into());
        };
        require(
            hello.status.mode == sc_view::response::SessionMode::Live,
            "driver mode mismatch",
        )?;
        require(
            hello.limits.lease_per_client == limits.lease_per_client,
            "child/client policy mismatch",
        )?;
        let initial = hello.status.key.ok_or("Missing source key")?;
        let (_, stats) = command(&mut client, initial, "db.stats", json!({}))?;
        let mut terminals = vec![stats];
        loop {
            if stop.load(Ordering::Acquire) {
                break;
            }
            let action = match actions.recv_timeout(Duration::from_millis(10)) {
                Ok(action) => action,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(_) => break,
            };
            let (key, terminal) = match action {
                Action::Center(key) => {
                    command(&mut client, key, "place.global", json!({"init":"center"}))
                }
                Action::Current(key) => {
                    command(&mut client, key, "place.global", json!({"init":"current"}))
                }
                Action::Constraints(key) => {
                    let path = work.join("review constraints a';$().sdc");
                    std::fs::write(&path, "create_clock -name review_clock -period 10\n")
                        .map_err(|e| e.to_string())?;
                    command(&mut client, key, "io.read_sdc", json!({"files":[path]}))
                }
            }?;
            terminals.push(terminal.clone());
            let observation = observe(&mut client, key, terminal);
            let failed = observation.is_err();
            if replies.send(observation).is_err() || failed {
                break;
            }
        }
        Ok(
            json!({"initial_key":initial,"terminals":terminals,"hello_limits":hello.limits,"work_retained":work.is_dir()}),
        )
    })();
    let cleanup = shutdown.finish();
    let mut evidence = result?;
    cleanup?;
    evidence["proxy_joined"] = json!(true);
    Ok(evidence)
}
impl LiveProbe {
    pub fn new(completion: Completion, state: String) -> Self {
        Self {
            actions: None,
            replies: None,
            stop: Arc::new(AtomicBool::new(false)),
            completion,
            phase: 0,
            before: BTreeMap::new(),
            previous: None,
            frozen: None,
            expected: None,
            terminals: Vec::new(),
            paused_key: None,
            paused_acquires: 0,
            latest: None,
            metadata: None,
            state,
        }
    }
    fn send(&self, action: Action) -> Result<(), String> {
        self.actions
            .as_ref()
            .ok_or("Driver not started")?
            .try_send(action)
            .map_err(|e| e.to_string())
    }
    fn receive(&mut self) -> Result<Option<Observation>, String> {
        match self
            .replies
            .as_ref()
            .ok_or("Driver not started")?
            .try_recv()
        {
            Ok(reply) => reply.map(Some),
            Err(mpsc::TryRecvError::Empty) => Ok(None),
            Err(error) => Err(error.to_string()),
        }
    }
    fn snapshot(&self, session: &sc_ui::Session) -> Result<Value, String> {
        let scene = session.scene.as_ref().ok_or("Missing displayed scene")?;
        let properties = session
            .inspection
            .properties
            .as_ref()
            .ok_or("Missing displayed properties")?;
        Ok(
            json!({"source_checkpoint":session.checkpoint,"state":self.state,"initial_geometry":self.before.iter().map(|(id,bounds)|json!({"object":id,"bounds":bounds})).collect::<Vec<_>>(),"accepted_geometry":scene.records().iter().filter(|record|record.layer==LayerKind::Instances).filter_map(|record|record.object.map(|object|json!({"object":object,"bounds":record.coordinates}))).collect::<Vec<_>>(),"accepted_properties":properties.data,"key":scene.key(),"paused_key":self.paused_key,"latest_key":self.latest,"observed_status":session.observed_status(),"paused_coalesced":self.phase>=5,"refresh_counts":session.refresh_counts(),"terminals":self.terminals,"mode":"live","work":match session.local_mode(){sc_ui::LocalMode::Live{command_run}=>Some(command_run),sc_ui::LocalMode::CheckpointReadOnly=>None},"limits":session.local_limits()}),
        )
    }
    #[allow(
        clippy::too_many_lines,
        reason = "one maintained native acceptance sequence checks real accepted state across pause and coherent promotion"
    )]
    pub fn poll(&mut self, app: &mut sc_ui::Workstation) -> Result<Option<Value>, String> {
        if self.phase == 7 {
            return Ok(self.metadata.clone());
        }
        if self.phase == 9 {
            if let Some(error) = app.local_error().map(str::to_owned) {
                let local = app
                    .local_for_review()
                    .ok_or("Failed open discarded display")?;
                require(
                    local.ready() && local.displayed_key() == self.latest,
                    "failed claim changed valid displayed state",
                )?;
                if let Some(metadata) = self.metadata.as_mut() {
                    metadata["failed_open"] = json!(error);
                }
                self.phase = 7;
                return Ok(self.metadata.clone());
            }
            return Ok(None);
        }
        if let Some(error) = app.local_error() {
            return Err(error.into());
        }
        let Some(session) = app.local_for_review() else {
            return Ok(None);
        };
        require(!session.disconnected, &session.status)?;
        if self.phase == 7 {
            return Ok(self.metadata.clone());
        }
        if !session.ready() {
            return Ok(None);
        }
        match self.phase {
            0 => {
                require(session.is_live(), "expected explicit live mode")?;
                require(
                    session.local_limits().lease_per_client
                        == if self.state == "unavailable" { 1 } else { 2 },
                    "live bootstrap must select two on both peers",
                )?;
                let sc_ui::LocalMode::Live { command_run } = session.local_mode() else {
                    return Err("Missing Work directory".into());
                };
                let work = command_run.clone();
                let target = session
                    .local_target()
                    .ok_or("Missing actual discovery target")?;
                let limits = session.local_limits().clone();
                self.before = session
                    .scene
                    .as_ref()
                    .ok_or("Missing initial scene")?
                    .records()
                    .iter()
                    .filter(|record| record.layer == LayerKind::Instances)
                    .filter_map(|record| record.object.map(|object| (object, record.coordinates)))
                    .collect();
                require(
                    self.before.len() == 20,
                    "real source must contain 20 instances",
                )?;
                let (tx, actions) = mpsc::sync_channel(1);
                let (replies, rx) = mpsc::sync_channel(1);
                let stop = self.stop.clone();
                let worker = std::thread::Builder::new()
                    .name("live-review-client".into())
                    .spawn(move || run(target, &limits, &work, &actions, &replies, &stop))
                    .map_err(|e| e.to_string())?;
                *self.completion.lock().map_err(|e| e.to_string())? = Some(worker);
                self.actions = Some(tx);
                self.replies = Some(rx);
                let key = session.displayed_key().ok_or("Missing initial key")?;
                self.previous = Some(ObjectRef {
                    key,
                    object: ObjectId {
                        kind: ObjectKind::Instance,
                        raw: 0,
                    },
                });
                session.select(self.previous.into_iter().collect());
                session.browse(sc_ui::Browse::Search("b0".into()));
                self.send(Action::Center(key))?;
                self.phase = 1;
            }
            1 => {
                if self.expected.is_none() {
                    self.expected = self.receive()?;
                }
                if self.state == "unavailable"
                    && self.expected.is_some()
                    && session.status.contains("Update unavailable")
                    && session.inspection.properties.is_some()
                    && session.inspection.full_bounds.is_some()
                {
                    require(
                        session.displayed_key() == self.previous.map(|object| object.key),
                        "refused candidate changed display",
                    )?;
                    self.metadata = Some(self.snapshot(session)?);
                    self.phase = 7;
                    return Ok(self.metadata.clone());
                }
                if let Some(expected) = &self.expected
                    && session.displayed_key() == Some(expected.key)
                {
                    require(
                        expected
                            .geometry
                            .iter()
                            .any(|(id, bounds)| self.before.get(id) != Some(bounds)),
                        "accepted placement changed no real instance bounds",
                    )?;
                    require(
                        session.inspection.selected.is_empty(),
                        "promotion retained old selection",
                    )?;
                    session.select(self.previous.into_iter().collect());
                    require(
                        session.inspection.selected.is_empty(),
                        "old full reference crossed promotion",
                    )?;
                    session.select(vec![ObjectRef {
                        key: expected.key,
                        object: expected.properties.object,
                    }]);
                    session.browse(sc_ui::Browse::Search("b0".into()));
                    self.phase = 2;
                }
            }
            2 => {
                let expected = self
                    .expected
                    .as_ref()
                    .ok_or("Missing first accepted expectation")?;
                let Some(properties) = &session.inspection.properties else {
                    return Ok(None);
                };
                if session.inspection.full_bounds.is_none() {
                    return Ok(None);
                }
                require(
                    properties.key == expected.key && properties.data == expected.properties,
                    "new-key GUI properties differ from service/source",
                )?;
                let geometry = session
                    .scene
                    .as_ref()
                    .ok_or("Missing promoted scene")?
                    .records()
                    .iter()
                    .filter(|record| record.layer == LayerKind::Instances)
                    .filter_map(|record| record.object.map(|id| (id, record.coordinates)))
                    .collect::<BTreeMap<_, _>>();
                require(
                    geometry == expected.geometry,
                    "promoted native geometry differs from accepted source",
                )?;
                self.terminals.push(expected.terminal.clone());
                self.paused_key = Some(expected.key);
                self.latest = Some(expected.key);
                self.paused_acquires = session.refresh_counts().0;
                self.frozen.clone_from(&session.scene);
                session.set_continuous_update(false);
                self.send(Action::Current(expected.key))?;
                self.expected = None;
                self.phase = 3;
            }
            3 => {
                if let Some(expected) = self.receive()? {
                    self.terminals.push(expected.terminal);
                    self.latest = Some(expected.key);
                    self.send(Action::Constraints(expected.key))?;
                    self.phase = 4;
                }
            }
            4 => {
                if let Some(expected) = self.receive()? {
                    self.terminals.push(expected.terminal.clone());
                    self.latest = Some(expected.key);
                    self.expected = Some(expected);
                    self.phase = 5;
                }
            }
            5 => {
                require(
                    session.displayed_key() == self.paused_key,
                    "paused display changed",
                )?;
                require(
                    session.refresh_counts().0 == self.paused_acquires,
                    "paused session acquired another view",
                )?;
                require(
                    session.scene.as_ref().map(sc_render::Scene::records)
                        == self.frozen.as_ref().map(sc_render::Scene::records),
                    "paused geometry changed",
                )?;
                if session.observed_status().and_then(|status| status.key) == self.latest {
                    require(
                        self.latest != self.paused_key,
                        "paused accepted changes produced no newer current key",
                    )?;
                    if self.state == "paused" {
                        self.metadata = Some(self.snapshot(session)?);
                        self.phase = 7;
                        return Ok(self.metadata.clone());
                    }
                    session.set_continuous_update(true);
                    self.phase = 6;
                }
            }
            6 => {
                let expected = self
                    .expected
                    .as_ref()
                    .ok_or("Missing latest accepted expectation")?;
                if session.displayed_key() != Some(expected.key) {
                    return Ok(None);
                }
                require(
                    session.refresh_counts().0 == self.paused_acquires + 1,
                    "resume did not coalesce to one latest acquisition",
                )?;
                require(
                    session.inspection.selected.is_empty(),
                    "resume retained old selection",
                )?;
                session.select(vec![ObjectRef {
                    key: expected.key,
                    object: expected.properties.object,
                }]);
                let name = expected
                    .properties
                    .properties
                    .iter()
                    .find_map(|property| {
                        if let sc_view::response::Property::Name(name) = property {
                            Some(name.clone())
                        } else {
                            None
                        }
                    })
                    .ok_or("Source instance name missing")?;
                session.browse(sc_ui::Browse::Search(name));
                self.phase = 8;
            }
            8 => {
                let expected = self.expected.as_ref().ok_or("Missing latest source")?;
                let Some(properties) = &session.inspection.properties else {
                    return Ok(None);
                };
                if session.inspection.full_bounds.is_none() {
                    return Ok(None);
                }
                require(
                    properties.key == expected.key && properties.data == expected.properties,
                    "resumed GUI properties do not match latest source",
                )?;
                let scene = session.scene.as_ref().ok_or("Missing final scene")?;
                let geometry = scene
                    .records()
                    .iter()
                    .filter(|record| record.layer == LayerKind::Instances)
                    .filter_map(|record| record.object.map(|id| (id, record.coordinates)))
                    .collect::<BTreeMap<_, _>>();
                require(
                    geometry == expected.geometry,
                    "resumed geometry does not match latest source",
                )?;
                self.metadata = Some(self.snapshot(session)?);
                self.phase = 7;
                if self.state == "open" {
                    let checkpoint = session.checkpoint.to_string_lossy().into_owned();
                    app.review_open_dialog(checkpoint, String::new());
                } else if self.state == "failed" {
                    let options = sc_ui::LocalOpenOptions {
                        checkpoint: session.checkpoint.clone(),
                        executable: session.local_target().map(|target| target.executable),
                        mode: session.local_mode().clone(),
                        limits: sc_view::limits::LimitConfig::default(),
                    };
                    self.phase = 9;
                    app.open_local(options);
                }
            }
            _ => {}
        }
        Ok(None)
    }
}
