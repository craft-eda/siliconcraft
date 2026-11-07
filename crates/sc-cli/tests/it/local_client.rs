//! Actual checkpoint -> sc serve -> sc rpc-proxy -> asynchronous typed client.
#![cfg(unix)]
#![allow(clippy::unwrap_used, reason = "test fixtures")]
#![allow(
    clippy::disallowed_methods,
    reason = "bounded subprocess test deadlines do not reach design outputs"
)]
use sc_core::{
    geom::{Orient, Point, Rect},
    id::{FootprintId, LibCellId, SiteId},
};
use sc_db::{
    Db, LibSet, MasterRef, PlaceStatus,
    library::{
        DelayKind, Footprint, Library, Master, MasterClass, Site, SiteClass, Symmetry, Thresholds,
        format::{self, Meta},
    },
};
use sc_view::timing::{AnalysisId, Check, Digest32, TimingRequest, TimingUnavailable};
use sc_view::{
    ObjectId, ObjectKind, RequestId,
    client::{Client, ClientEvent, DisplayRequest, LocalTarget, ViewReply},
    error::{ErrorKind, ViewError},
    limits::Limits,
    request::{AcquireLatest, LayerKind, PropertiesQuery, Request, TileQuery, TimingQuery, Undo},
    response::{Property, PropertyMaster, PropertyOrientation, PropertyStatus},
};
use std::{
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};
struct Server(Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
#[allow(
    clippy::too_many_lines,
    reason = "explicit compiled-library and constrained checkpoint fixture"
)]
fn checkpoint(path: &Path, library_path: &Path, constrained: bool) -> u32 {
    let library = Library {
        name: "local-test".into(),
        dbu_per_micron: 1000,
        manufacturing_grid: 1,
        delay: DelayKind::Unit { delay_ps: 1.0 },
        ref_slew: None,
        thresholds: Thresholds::default(),
        design_rules: sc_db::library::DesignRules::default(),
        source_units: None,
        inputs: vec![],
        layers: vec![],
        sites: vec![Site {
            name: "site".into(),
            class: SiteClass::Core,
            size: Point { x: 5, y: 10 },
            symmetry: Symmetry::default(),
        }],
        masters: vec![Master {
            name: "cell".into(),
            class: MasterClass::Core,
            size: Point { x: 5, y: 10 },
            site: Some(SiteId::new(0)),
            symmetry: Symmetry::default(),
            area_um2: None,
            dont_use: false,
            special: vec![],
            has_liberty: false,
            liberty_footprint: None,
            estimated: false,
            buses: vec![],
            pins: vec![],
            obstructions: vec![],
            seq: None,
            arcs: vec![],
            family: None,
            footprint: FootprintId::new(0),
        }],
        families: vec![],
        route: sc_db::library::route::RouteRules {
            vias: vec![],
            via_rules: vec![],
            layers: vec![],
            ..Default::default()
        },
        footprints: vec![Footprint {
            members: vec![LibCellId::new(0)],
        }],
    };
    let bytes = format::encode(
        &library,
        [1; 32],
        &Meta {
            tool_version: "test".into(),
            input_paths: vec![],
        },
    )
    .unwrap();
    format::write_file(library_path, &bytes).unwrap();
    let libs = LibSet::load("corner", &[library_path.to_str().unwrap().into()]).unwrap();
    let mut db = Db::new();
    let mut tx = db.begin();
    tx.set_libs(libs).unwrap();
    let top = tx.add_module("checkpoint_top");
    tx.set_top(Some(top)).unwrap();
    if constrained {
        use sc_db::constraints::{Cmd, Constraint, SrcSpan};
        tx.add_constraints(
            "source.sdc",
            vec![Constraint {
                file: 0,
                at: SrcSpan { start: 0, end: 1 },
                cmd: Cmd::CreateClock {
                    name: Some("virtual".into()),
                    period: 10.0,
                    waveform: None,
                    sources: vec![],
                    add: false,
                },
            }],
        )
        .unwrap();
    }
    tx.set_die(Some(Rect::new(
        Point { x: -100, y: -200 },
        Point { x: 700, y: 900 },
    )))
    .unwrap();
    let instance = tx
        .add_inst("source_cell", top, MasterRef::LibCell(LibCellId::new(0)))
        .unwrap();
    tx.place(
        instance,
        Point { x: 13, y: 29 },
        Orient::E,
        PlaceStatus::Placed,
    )
    .unwrap();
    let _ = tx.commit("fixture");
    sc_db::checkpoint::write(
        &db,
        sc_db::checkpoint::CheckpointHash::root(b"local-client"),
        "test",
        sc_api::fact::FactSet::from_iter([
            sc_api::fact::Fact::Library,
            sc_api::fact::Fact::Netlist,
            sc_api::fact::Fact::Floorplan,
            sc_api::fact::Fact::Placed,
        ]),
        path,
    )
    .unwrap();
    let reader = sc_db::checkpoint::Reader::open_copy(path, path.parent().unwrap()).unwrap();
    let loaded = Db::from_checkpoint(&reader, &sc_app::sections::section_registry()).unwrap();
    assert_eq!(
        loaded.snapshot().design.insts.name.get(instance.raw()),
        db.snapshot().design.insts.name.get(instance.raw())
    );
    instance.raw()
}
/// Admission is nonblocking by contract: `submit` takes the shared queue (and the lease
/// record) with `try_lock`, so it answers `Busy` while the client worker holds them for
/// a moment. The caller tries again at once; it never sleeps.
trait SubmitReady {
    fn submit_ready(&mut self, request: &Request) -> Result<RequestId, ViewError>;
    fn submit_view_ready(
        &mut self,
        view: &DisplayRequest,
        request: &Request,
    ) -> Result<RequestId, ViewError>;
}
impl SubmitReady for Client {
    fn submit_ready(&mut self, request: &Request) -> Result<RequestId, ViewError> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match self.submit(request) {
                Err(error) if error.kind == ErrorKind::Busy && Instant::now() < deadline => {
                    std::thread::yield_now();
                }
                other => return other,
            }
        }
    }
    fn submit_view_ready(
        &mut self,
        view: &DisplayRequest,
        request: &Request,
    ) -> Result<RequestId, ViewError> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match self.submit_view(view, request) {
                Err(error) if error.kind == ErrorKind::Busy && Instant::now() < deadline => {
                    std::thread::yield_now();
                }
                other => return other,
            }
        }
    }
}
fn wait(client: &mut Client, id: RequestId) -> Result<ViewReply, sc_view::client::ClientError> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let events = client.poll();
        assert!(
            events.len() <= 1,
            "unexpected concurrent replies: {events:?}"
        );
        if let Some(event) = events.into_iter().next() {
            match event {
                ClientEvent::Response { request, reply } => {
                    assert_eq!(request, id);
                    return reply;
                }
                ClientEvent::Disconnected(error) => panic!("disconnected: {error:?}"),
            }
        }
        assert!(Instant::now() < deadline, "timeout awaiting {id:?}");
        std::thread::sleep(Duration::from_millis(1));
    }
}
#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one actual CLI process chain checks real geometry, inspection, errors and owned cleanup"
)]
fn actual_checkpoint_roundtrip_exposes_source_instance_geometry_and_properties() {
    checkpoint_roundtrip(false);
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "actual matching executable, checkpoint and charged raw observation round trip"
)]
fn observation_query_local_real_service_round_trip() {
    let directory = tempfile::Builder::new()
        .prefix("sco-")
        .tempdir_in("/tmp")
        .unwrap();
    let discovery = directory.path().join("discovery");
    std::fs::create_dir(&discovery).unwrap();
    std::fs::set_permissions(&discovery, std::fs::Permissions::from_mode(0o700)).unwrap();
    let source = directory.path().join("input.sckpt");
    checkpoint(&source, &directory.path().join("source.sclib"), false);
    // The observation fixture needs a real checker run, beyond its row prerequisite.
    let reader = sc_db::checkpoint::Reader::open_copy(&source, directory.path()).unwrap();
    let mut db = Db::from_checkpoint(&reader, &sc_app::sections::section_registry()).unwrap();
    let mut tx = db.begin();
    tx.add_row(
        "row",
        "site",
        Point { x: 0, y: 0 },
        Orient::N,
        100,
        Point { x: 5, y: 0 },
    );
    let _ = tx.commit("observation row");
    drop(reader);
    sc_db::checkpoint::write(
        &db,
        sc_db::checkpoint::CheckpointHash::root(b"local-observations"),
        "test",
        sc_api::fact::FactSet::from_iter([
            sc_api::fact::Fact::Library,
            sc_api::fact::Fact::Netlist,
            sc_api::fact::Fact::Floorplan,
            sc_api::fact::Fact::Placed,
        ]),
        &source,
    )
    .unwrap();
    let original = std::fs::read(&source).unwrap();
    eprintln!(
        "observation fixture bytes={} blake3={}",
        original.len(),
        blake3::hash(&original)
    );
    let executable = Path::new(env!("CARGO_BIN_EXE_sc"));
    let limits = Limits {
        transient_entries: 3,
        ..Limits::default()
    };
    let limit_path = directory.path().join("limits.json");
    std::fs::write(&limit_path, serde_json::to_vec(&limits).unwrap()).unwrap();
    let mut server = Server(
        Command::new(executable)
            .arg("serve")
            .arg("--run")
            .arg(&discovery)
            .arg("--limits")
            .arg(&limit_path)
            .arg("--")
            .arg(&source)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(15);
    while !discovery.join("session.json").exists() {
        assert!(
            server.0.try_wait().unwrap().is_none(),
            "observation server exited before readiness"
        );
        assert!(Instant::now() < deadline, "observation discovery timeout");
        std::thread::sleep(Duration::from_millis(1));
    }
    let mut client = Client::connect_local(
        LocalTarget {
            executable: executable.into(),
            run: discovery.clone(),
        },
        limits,
    )
    .unwrap();
    let ViewReply::Hello(hello) = wait(&mut client, RequestId(1)).unwrap() else {
        panic!("missing hello")
    };
    assert_eq!(hello.version, sc_view::request::Version::CURRENT);
    assert_eq!(hello.version.minor, 10);
    assert!(hello.status.capabilities.observations);
    let session = hello.status.session;
    let key = hello.status.key.unwrap();
    let id = client
        .submit_ready(&Request::ObservationsQuery(
            sc_view::observation::ObservationsQuery {
                session,
                after: 0,
                limit: 2,
            },
        ))
        .unwrap();
    let ViewReply::Observations(initial) = wait(&mut client, id).unwrap() else {
        panic!("missing initial observations")
    };
    let initial = initial.decode().unwrap();
    assert_eq!(initial.last_sequence, 0);
    assert_eq!(
        initial.current.state,
        sc_view::observation::ObservedStepState::Idle
    );
    let id = client
        .submit_ready(&Request::CommandRequest(sc_view::request::CommandRequest {
            expected: key,
            registry_id: "place.check".into(),
            params: serde_json::json!({"require":"report"}),
            knob_overrides: std::collections::BTreeMap::new(),
        }))
        .unwrap();
    let ViewReply::Command(terminal) = wait(&mut client, id).unwrap() else {
        panic!("missing unchanged command terminal")
    };
    eprintln!(
        "actual command outcome={:?} report={:?}",
        terminal.outcome,
        terminal.decode_report().unwrap()
    );
    assert_eq!(
        terminal.outcome,
        sc_view::response::CommandOutcome::Accepted
    );
    assert_eq!(terminal.key, Some(key));
    let report = terminal.decode_report().unwrap();
    let sc_view::response::CommandReportAvailability::Available { data } = report else {
        panic!("missing full report")
    };
    assert!(
        data.diagnostics
            .iter()
            .any(|d| d.code().as_str() == "PLC0107")
    );
    let mut after = 0;
    let mut kinds = Vec::new();
    let mut receipt = false;
    let mut high = 0;
    loop {
        let id = client
            .submit_ready(&Request::ObservationsQuery(
                sc_view::observation::ObservationsQuery {
                    session,
                    after,
                    limit: 2,
                },
            ))
            .unwrap();
        let ViewReply::Observations(page) = wait(&mut client, id).unwrap() else {
            panic!("missing raw page")
        };
        assert!(page.raw().contains("current"));
        let held = page.clone();
        client.release_completed(id);
        drop(page);
        let page = held.decode().unwrap();
        eprintln!(
            "actual observation through={} high={} current_progress={:?} records={:?}",
            page.through, page.last_sequence, page.current.progress, page.records
        );
        high = high.max(page.last_sequence);
        assert_eq!(
            page.current.state,
            sc_view::observation::ObservedStepState::Ok
        );
        assert_eq!(page.current.key, Some(key));
        assert_eq!(page.current.progress.done, 1);
        assert_eq!(page.current.progress.total, 0);
        for record in &page.records {
            if let sc_view::observation::ObservationBody::AcceptedDiagnostic {
                diagnostic, ..
            } = &record.body
            {
                assert_eq!(diagnostic.code, "PLC0107");
                receipt = true;
            }
            kinds.push(match record.body {
                sc_view::observation::ObservationBody::Gap { .. } => "gap",
                sc_view::observation::ObservationBody::Progress { .. } => "progress",
                sc_view::observation::ObservationBody::StepState { .. } => "state",
                _ => "diagnostic",
            });
        }
        after = page.through;
        if !page.more {
            break;
        }
    }
    assert_eq!(high, 6);
    assert_eq!(kinds, ["gap", "diagnostic", "progress", "state"]);
    assert!(
        receipt,
        "real production diagnostic receipt was not retained"
    );
    assert_eq!(original, std::fs::read(&source).unwrap());
    eprintln!(
        "actual application1.3 observations high={high} kinds={kinds:?}; frame1.0, source unchanged"
    );
    let completion = client.take_shutdown().unwrap();
    drop(client);
    completion.finish().unwrap();
    // This guard owns only this fixture's temporary child.
    assert!(
        Command::new("kill")
            .arg("-TERM")
            .arg(server.0.id().to_string())
            .status()
            .unwrap_or_else(|e| panic!("spawn `kill` from PATH: {e}"))
            .success()
    );
    assert_eq!(server.0.wait().unwrap().code(), Some(143));
    assert!(!discovery.join("session.sock").exists());
    assert!(!discovery.join("session.json").exists());
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one real process fixture covers both modes, complete command results, literal paths and owned shutdown"
)]
fn live_executable_executes_real_mutation_and_query_without_changing_source() {
    for live in [false, true] {
        let directory = tempfile::Builder::new()
            .prefix("scc-")
            .tempdir_in("/tmp")
            .unwrap();
        let discovery = directory.path().join("r a';$()");
        std::fs::create_dir(&discovery).unwrap();
        std::fs::set_permissions(&discovery, std::fs::Permissions::from_mode(0o700)).unwrap();
        let source = directory.path().join("--source a';$().sckpt");
        checkpoint(&source, &directory.path().join("source.sclib"), false);
        let original = std::fs::read(&source).unwrap();
        let command_run = directory.path().join("work a';$()");
        let limits = Limits {
            lease_per_client: 2,
            ..Limits::default()
        };
        let limits_file = directory.path().join("limits a';$().json");
        std::fs::write(&limits_file, serde_json::to_vec(&limits).unwrap()).unwrap();
        let executable = Path::new(env!("CARGO_BIN_EXE_sc"));
        let mut command = Command::new(executable);
        command.arg("serve").arg("--run").arg(&discovery);
        command.arg("--limits").arg(&limits_file);
        if live {
            command.arg("--live").arg("--command-run").arg(&command_run);
        }
        command.arg("--").arg(&source);
        let mut server = Server(
            command
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::inherit())
                .spawn()
                .unwrap(),
        );
        let deadline = Instant::now() + Duration::from_secs(15);
        while !discovery.join("session.json").exists() {
            assert!(
                server.0.try_wait().unwrap().is_none(),
                "server exited before command readiness"
            );
            assert!(Instant::now() < deadline, "discovery timeout");
            std::thread::sleep(Duration::from_millis(1));
        }
        let mut client = Client::connect_local(
            LocalTarget {
                executable: executable.into(),
                run: discovery.clone(),
            },
            limits,
        )
        .unwrap();
        let ViewReply::Hello(hello) = wait(&mut client, RequestId(1)).unwrap() else {
            panic!("missing hello")
        };
        assert_eq!(hello.version.minor, 10);
        assert_eq!(hello.status.readiness, sc_view::response::Readiness::Ready);
        let initial = hello.status.key.unwrap();
        assert_eq!(hello.limits.lease_per_client, 2);
        let display = if live {
            let id = client
                .submit_ready(&Request::AcquireLatest(AcquireLatest {}))
                .unwrap();
            let ViewReply::Lease(lease) = wait(&mut client, id).unwrap() else {
                panic!("missing initial live lease")
            };
            let lease = (*lease).clone();
            let display = client.begin_view(lease.clone());
            assert!(client.view_is_valid(&display));
            Some((lease, display))
        } else {
            None
        };
        let query = |expected, registry_id: &str, params| {
            Request::CommandRequest(sc_view::request::CommandRequest {
                expected,
                registry_id: registry_id.into(),
                params,
                knob_overrides: std::collections::BTreeMap::default(),
            })
        };
        let id = client
            .submit_ready(&query(initial, "db.stats", serde_json::json!({})))
            .unwrap();
        let ViewReply::Command(stats) = wait(&mut client, id).unwrap() else {
            panic!("missing query command")
        };
        assert_eq!(stats.outcome, sc_view::response::CommandOutcome::Accepted);
        assert_eq!(stats.key, Some(initial));
        let sc_view::response::CommandReportAvailability::Available { data } =
            stats.decode_report().unwrap()
        else {
            panic!("missing complete stats report")
        };
        assert_eq!(data.output["modules"], 1);
        let export = directory.path().join("query a';$().def");
        let id = client
            .submit_ready(&query(
                initial,
                "io.write_def",
                serde_json::json!({"out":export,"def_version":"5.8"}),
            ))
            .unwrap();
        let ViewReply::Command(exported) = wait(&mut client, id).unwrap() else {
            panic!("missing query export result")
        };
        let sc_view::response::CommandReportAvailability::Available { data } =
            exported.decode_report().unwrap()
        else {
            panic!("missing query export report")
        };
        assert_eq!(
            exported.outcome,
            sc_view::response::CommandOutcome::Accepted,
            "{:?}",
            data.diagnostics
        );
        assert!(
            std::fs::read_to_string(&export)
                .unwrap()
                .contains("DESIGN checkpoint_top")
        );
        let constraints = directory.path().join("clock a';$().sdc");
        std::fs::write(&constraints, "create_clock -name test_clock -period 10\n").unwrap();
        let id = client
            .submit_ready(&query(
                initial,
                "io.read_sdc",
                serde_json::json!({"files":[constraints]}),
            ))
            .unwrap();
        if live {
            let ViewReply::Command(result) = wait(&mut client, id).unwrap() else {
                panic!("missing mutation result")
            };
            let sc_view::response::CommandReportAvailability::Available { data } =
                result.decode_report().unwrap()
            else {
                panic!("missing mutation report")
            };
            assert_eq!(
                result.outcome,
                sc_view::response::CommandOutcome::Accepted,
                "{:?}",
                data.diagnostics
            );
            assert_eq!(
                result.recovery,
                sc_view::response::CommandRecovery::NotNeeded
            );
            let current = result.key.unwrap();
            assert_ne!(current, initial);
            let (old_lease, old_display) = display.unwrap();
            // The terminal only queues the publication; the catalog worker
            // installs it as the latest view later. Until then the server answers
            // Unavailable (or a lease of an older view). Wait for the event that
            // the accepted view is the latest, asking at the server's refresh
            // cadence. The guard only turns a lost publication into a failure
            // and is far above any scheduling delay.
            assert_eq!(
                result.publication,
                sc_view::response::PublicationStatus::Queued
            );
            let cadence = Duration::from_millis(hello.limits.refresh_ms);
            let deadline = Instant::now() + Duration::from_secs(120);
            let replacement = loop {
                let id = client
                    .submit_ready(&Request::AcquireLatest(AcquireLatest {}))
                    .unwrap();
                let lease = match wait(&mut client, id) {
                    Ok(ViewReply::Lease(lease)) => (*lease).clone(),
                    Err(error) if error.kind == sc_view::error::ErrorKind::Unavailable => {
                        assert!(
                            Instant::now() < deadline,
                            "accepted publication was never installed: {error:?}"
                        );
                        std::thread::sleep(cadence);
                        continue;
                    }
                    other => panic!("missing candidate lease: {other:?}"),
                };
                if lease.key == current {
                    break lease;
                }
                let id = client
                    .submit_ready(&Request::ReleaseLease(sc_view::request::ReleaseLease {
                        lease: lease.lease,
                        key: lease.key,
                    }))
                    .unwrap();
                assert!(matches!(wait(&mut client, id).unwrap(), ViewReply::Unit(_)));
                assert!(
                    Instant::now() < deadline,
                    "accepted publication did not become acquirable"
                );
                std::thread::sleep(cadence);
            };
            let candidate = client.stage_view(replacement.clone()).unwrap();
            assert!(client.view_is_valid(&old_display));
            let tile_request = |lease: &sc_view::response::Lease| {
                Request::TileQuery(TileQuery {
                    bounds: sc_view::request::TileBounds::Clipped,
                    lease: lease.lease,
                    key: lease.key,
                    rect: Rect::new(Point { x: -500, y: -500 }, Point { x: 1000, y: 1000 }),
                    lod: 2,
                    min_area: 0,
                    layers: vec![LayerKind::Die, LayerKind::Instances],
                    max_records: 8,
                })
            };
            let old_id = client.submit_ready(&tile_request(&old_lease)).unwrap();
            let old_reply = wait(&mut client, old_id).unwrap();
            assert!(client.accept(&old_display, old_id, &old_reply));
            let id = client
                .submit_view_ready(&candidate, &tile_request(&replacement))
                .unwrap();
            let candidate_reply = wait(&mut client, id).unwrap();
            assert!(client.accept(&candidate, id, &candidate_reply));
            for (reply, key) in [(&old_reply, initial), (&candidate_reply, current)] {
                let ViewReply::Tile(tile) = reply else {
                    panic!("missing real handover tile")
                };
                assert_eq!(tile.metadata.key, key);
                assert_eq!(tile.records[0].coordinates, [-100, -200, 700, 900]);
                assert_eq!(tile.records[1].coordinates, [13, 29, 23, 34]);
            }
            client.promote_view(&candidate).unwrap();
            assert!(!client.view_is_valid(&old_display));
            assert!(client.view_is_valid(&candidate));
            assert!(!client.accept(&candidate, old_id, &old_reply));
            let id = client.submit_ready(&tile_request(&replacement)).unwrap();
            let reply = wait(&mut client, id).unwrap();
            assert!(client.accept(&candidate, id, &reply));
            let id = client
                .submit_ready(&query(current, "db.stats", serde_json::json!({})))
                .unwrap();
            let ViewReply::Command(after) = wait(&mut client, id).unwrap() else {
                panic!("missing query after mutation")
            };
            assert_eq!(after.outcome, sc_view::response::CommandOutcome::Accepted);
            assert_eq!(after.key, Some(current));
            assert!(
                command_run
                    .join("checkpoints/session_input.initial.sckpt")
                    .is_file()
            );
            assert!(
                command_run
                    .join("checkpoints/session_command.c3.sckpt")
                    .is_file()
            );
            assert!(
                command_run
                    .join("checkpoints/session_command.c4.alias")
                    .is_file()
            );
            let stale_export = directory.path().join("stale.def");
            let id = client
                .submit_ready(&query(
                    initial,
                    "io.write_def",
                    serde_json::json!({"out":stale_export,"def_version":"5.8"}),
                ))
                .unwrap();
            let stale = wait(&mut client, id).unwrap_err();
            assert_eq!(stale.kind, sc_view::error::ErrorKind::StaleView);
            assert!(!stale_export.exists());
        } else {
            let error = wait(&mut client, id).unwrap_err();
            assert_eq!(error.kind, sc_view::error::ErrorKind::ReadOnly);
            assert!(error.message.contains("Query classification"));
        }
        let shutdown = client.take_shutdown().unwrap();
        drop(client);
        shutdown.finish().unwrap();
        assert!(
            Command::new("kill")
                .arg("-TERM")
                .arg(server.0.id().to_string())
                .status()
                .unwrap_or_else(|e| panic!("spawn `kill` from PATH: {e}"))
                .success()
        );
        assert_eq!(server.0.wait().unwrap().code(), Some(143));
        assert!(!discovery.join("session.sock").exists());
        assert!(!discovery.join("session.json").exists());
        assert_eq!(std::fs::read(&source).unwrap(), original);
    }
}
#[test]
#[ignore = "flaky under load, #809"]
fn constrained_complete_configuration_refuses_unbounded_analysis() {
    checkpoint_roundtrip(true);
}
#[allow(
    clippy::too_many_lines,
    reason = "one actual CLI process chain checks real geometry, timing boundary and owned cleanup"
)]
fn checkpoint_roundtrip(constrained: bool) {
    let directory = tempfile::Builder::new()
        .prefix("scl-")
        .tempdir_in("/tmp")
        .unwrap();
    let run = directory.path().join("r a';$()");
    std::fs::create_dir(&run).unwrap();
    std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o700)).unwrap();
    let path = directory.path().join("source.sckpt");
    let raw = checkpoint(&path, &directory.path().join("source.sclib"), constrained);
    let before = std::fs::read(&path).unwrap();
    let timing_path = directory.path().join("timing.json");
    if constrained {
        std::fs::write(&timing_path,br#"{"timing.grain":4,"timing.delay_calc":"estimate","timing.pd_degree":11,"timing.pd_alpha":0.45,"timing.net_model":"ceff","timing.ceff_iterations":8,"timing.wire":"none","timing.paths_per_endpoint":1,"timing.latch_iterations":16,"timing.exc_states":65536,"timing.check_full":false,"timing.gain_target":4.0,"timing.level_spare":0.125,"timing.overflow_rebuild":0.01,"timing.cone_limit":10000,"timing.preset_clear_arcs":false,"timing.clocks":"sdc","wire.signal_layer_range":[],"wire.clock_layer_range":[],"wire.signal_r_kohm_per_um":-1.0,"wire.signal_c_ff_per_um":-1.0,"wire.clock_r_kohm_per_um":-1.0,"wire.clock_c_ff_per_um":-1.0,"kernel.backend.sta":"cpu"}"#).unwrap();
    }
    let executable = Path::new(env!("CARGO_BIN_EXE_sc"));
    let mut command = Command::new(executable);
    command.arg("serve").arg(&path).arg("--run").arg(&run);
    if constrained {
        command.arg("--timing-config").arg(&timing_path);
    }
    let mut server = Server(
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while !run.join("session.json").exists() {
        assert!(
            server.0.try_wait().unwrap().is_none(),
            "server exited before discovery"
        );
        assert!(Instant::now() < deadline, "discovery timeout");
        std::thread::sleep(Duration::from_millis(1));
    }
    let limits = Limits {
        refresh_ms: 1,
        ..Limits::default()
    };
    let mut client = Client::connect_local(
        LocalTarget {
            executable: executable.into(),
            run: run.clone(),
        },
        limits,
    )
    .unwrap();
    let ViewReply::Hello(hello) = wait(&mut client, RequestId(1)).unwrap() else {
        panic!("missing hello")
    };
    let session = hello.status.session;
    assert_eq!(
        hello.status.mode,
        sc_view::response::SessionMode::CheckpointReadOnly
    );
    assert!(hello.status.command_state.is_some());
    assert!(!hello.status.capabilities.undo);
    assert!(!hello.status.capabilities.redo);
    assert_eq!(hello.version, sc_view::request::Version::CURRENT);
    assert!(!hello.timing.positive_analysis);
    assert_eq!(hello.timing.configuration.is_some(), constrained);
    let configuration = hello.timing.configuration;
    let id = client
        .submit_ready(&Request::AcquireLatest(AcquireLatest {}))
        .unwrap();
    let ViewReply::Lease(lease) = wait(&mut client, id).unwrap() else {
        panic!("missing lease")
    };
    assert_eq!(lease.key.session, session);
    let lease = (*lease).clone();
    let display = client.begin_view(lease.clone());
    let query = Request::TileQuery(TileQuery {
        bounds: sc_view::request::TileBounds::Clipped,
        lease: lease.lease,
        key: lease.key,
        rect: Rect::new(Point { x: -500, y: -500 }, Point { x: 1000, y: 1000 }),
        lod: 2,
        min_area: 0,
        layers: vec![LayerKind::Die, LayerKind::Instances],
        max_records: 8,
    });
    let id = client.submit_ready(&query).unwrap();
    let value = wait(&mut client, id).unwrap();
    assert!(client.accept(&display, id, &value));
    let ViewReply::Tile(tile) = value else {
        panic!("missing tile")
    };
    assert_eq!(tile.metadata.key, lease.key);
    assert_eq!(tile.records.len(), 2);
    assert_eq!(tile.records[0].layer, LayerKind::Die);
    assert_eq!(tile.records[0].coordinates, [-100, -200, 700, 900]);
    let object = ObjectId {
        kind: ObjectKind::Instance,
        raw,
    };
    assert_eq!(tile.records[1].object, Some(object));
    assert_eq!(tile.records[1].coordinates, [13, 29, 23, 34]);
    let id = client
        .submit_ready(&Request::PropertiesQuery(PropertiesQuery {
            lease: lease.lease,
            key: lease.key,
            object,
            limit: 16,
            cursor: None,
        }))
        .unwrap();
    let ViewReply::Properties(properties) = wait(&mut client, id).unwrap() else {
        panic!("missing properties")
    };
    assert_eq!(properties.data.object, object);
    assert_eq!(
        properties.data.properties,
        vec![
            Property::Name("source_cell".into()),
            Property::Master(PropertyMaster::LibraryCell {
                raw: 0,
                name: "cell".into()
            }),
            Property::Location { x: 13, y: 29 },
            Property::Orientation(PropertyOrientation::E),
            Property::Status(PropertyStatus::Placed)
        ]
    );
    let id = client
        .submit_ready(&Request::Undo(Undo {
            expected: hello.status.command_state.unwrap(),
        }))
        .unwrap();
    let error = wait(&mut client, id).unwrap_err();
    assert_eq!(error.kind, sc_view::error::ErrorKind::ReadOnly);
    assert_eq!(error.message, "session is read-only");
    let command = Request::CommandRequest(sc_view::request::CommandRequest {
        expected: lease.key,
        registry_id: "db.stats".into(),
        params: serde_json::json!({"literal":"source","nested":[{"a":true}]}),
        knob_overrides: std::collections::BTreeMap::new(),
    });
    let id = client.submit_ready(&command).unwrap();
    drop(command);
    let ViewReply::Command(command_error) = wait(&mut client, id).unwrap() else {
        panic!("missing checked command response")
    };
    assert_eq!(
        command_error.outcome,
        sc_view::response::CommandOutcome::Rejected
    );
    let sc_view::response::CommandReportAvailability::Available { data } =
        command_error.decode_report().unwrap()
    else {
        panic!("missing complete diagnostic report")
    };
    assert_eq!(data.diagnostics[0].code().as_str(), "API0001");
    assert!(data.diagnostics[0].message.contains("unknown field"));
    let id = client
        .submit_ready(&Request::TimingQuery(TimingQuery {
            lease: lease.lease,
            key: lease.key,
            query: sc_view::timing::TimingRequest::Availability,
        }))
        .unwrap();
    let ViewReply::Timing(timing) = wait(&mut client, id).unwrap() else {
        panic!("wrong timing family")
    };
    assert_eq!(timing.key, lease.key);
    assert_eq!(
        timing.data.reasons,
        if constrained {
            vec![TimingUnavailable::BoundedAnalysisUnsupported]
        } else {
            vec![
                TimingUnavailable::MissingConstraints,
                TimingUnavailable::MissingConfiguration,
            ]
        }
    );
    let library = timing.data.library.as_ref().unwrap();
    assert_eq!(library.corner, "corner");
    assert_eq!(library.bodies.len(), 1);
    assert_eq!(timing.data.scenario, 0);
    if let Some(configuration) = configuration {
        for (endpoint, cursor, detail) in [
            (
                Some(ObjectId {
                    kind: ObjectKind::Pin,
                    raw: u32::MAX,
                }),
                None,
                "pin is invalid or deleted",
            ),
            (
                None,
                Some(sc_view::request::Cursor("x".into())),
                "cursors are unavailable",
            ),
        ] {
            let id = client
                .submit_ready(&Request::TimingQuery(TimingQuery {
                    lease: lease.lease,
                    key: lease.key,
                    query: TimingRequest::Endpoints {
                        analysis: AnalysisId {
                            key: lease.key,
                            configuration,
                        },
                        check: Check::Setup,
                        endpoint,
                        limit: 1,
                        cursor,
                    },
                }))
                .unwrap();
            let error = wait(&mut client, id).unwrap_err();
            assert_eq!(error.kind, sc_view::error::ErrorKind::InvalidParams);
            assert!(error.message.contains(detail));
        }
        let id = client
            .submit_ready(&Request::TimingQuery(TimingQuery {
                lease: lease.lease,
                key: lease.key,
                query: TimingRequest::Summary {
                    analysis: AnalysisId {
                        key: lease.key,
                        configuration,
                    },
                    check: Check::Setup,
                },
            }))
            .unwrap();
        let ViewReply::Timing(report) = wait(&mut client, id).unwrap() else {
            panic!("wrong timing family")
        };
        assert_eq!(
            report.data.reasons,
            vec![TimingUnavailable::BoundedAnalysisUnsupported]
        );
        let id = client
            .submit_ready(&Request::TimingQuery(TimingQuery {
                lease: lease.lease,
                key: lease.key,
                query: TimingRequest::Summary {
                    analysis: AnalysisId {
                        key: lease.key,
                        configuration: Digest32([0; 32]),
                    },
                    check: Check::Hold,
                },
            }))
            .unwrap();
        let e = wait(&mut client, id).unwrap_err();
        assert_eq!(e.kind, sc_view::error::ErrorKind::InvalidParams);
        assert!(e.message.contains("advertised configuration"));
    }
    drop(client);
    let status = Command::new("kill")
        .arg("-TERM")
        .arg(server.0.id().to_string())
        .status()
        .unwrap_or_else(|e| panic!("spawn `kill` from PATH: {e}"));
    assert!(status.success());
    assert_eq!(server.0.wait().unwrap().code(), Some(143));
    assert!(!run.join("session.json").exists());
    assert!(!run.join("session.sock").exists());
    assert_eq!(std::fs::read(&path).unwrap(), before);
}
