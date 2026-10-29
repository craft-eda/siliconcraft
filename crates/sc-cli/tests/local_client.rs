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
use sc_view::{
    ObjectId, ObjectKind, RequestId,
    client::{Client, ClientEvent, LocalTarget, ViewReply},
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
fn checkpoint(path: &Path, library_path: &Path) -> u32 {
    let library = Library {
        name: "local-test".into(),
        dbu_per_micron: 1000,
        manufacturing_grid: 1,
        delay: DelayKind::Unit { delay_ps: 1.0 },
        ref_slew: None,
        thresholds: Thresholds::default(),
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
            has_liberty: false,
            liberty_footprint: None,
            pins: vec![],
            obstructions: vec![],
            seq: None,
            arcs: vec![],
            family: None,
            footprint: FootprintId::new(0),
        }],
        families: vec![],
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
        sc_api::fact::FactSet::default(),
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
    let directory = tempfile::Builder::new()
        .prefix("scl-")
        .tempdir_in("/tmp")
        .unwrap();
    let run = directory.path().join("r a';$()");
    std::fs::create_dir(&run).unwrap();
    std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o700)).unwrap();
    let path = directory.path().join("source.sckpt");
    let raw = checkpoint(&path, &directory.path().join("source.sclib"));
    let executable = Path::new(env!("CARGO_BIN_EXE_sc"));
    let mut server = Server(
        Command::new(executable)
            .arg("serve")
            .arg(&path)
            .arg("--run")
            .arg(&run)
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
    let session = hello.session;
    let id = client
        .submit(&Request::AcquireLatest(AcquireLatest {}))
        .unwrap();
    let ViewReply::Lease(lease) = wait(&mut client, id).unwrap() else {
        panic!("missing lease")
    };
    assert_eq!(lease.key.session, session);
    let lease = (*lease).clone();
    let display = client.begin_view(lease.clone());
    let query = Request::TileQuery(TileQuery {
        lease: lease.lease,
        key: lease.key,
        rect: Rect::new(Point { x: -500, y: -500 }, Point { x: 1000, y: 1000 }),
        lod: 2,
        layers: vec![LayerKind::Die, LayerKind::Instances],
        max_records: 8,
    });
    let id = client.submit(&query).unwrap();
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
        .submit(&Request::PropertiesQuery(PropertiesQuery {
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
        .submit(&Request::Undo(Undo {
            expected: lease.key,
        }))
        .unwrap();
    let error = wait(&mut client, id).unwrap_err();
    assert_eq!(error.kind, sc_view::error::ErrorKind::ReadOnly);
    assert_eq!(error.message, "server is read-only");
    let command = Request::CommandRequest(sc_view::request::CommandRequest {
        expected: lease.key,
        registry_id: "db.stats".into(),
        params: serde_json::json!({"literal":"source","nested":[{"a":true}]}),
        knob_overrides: std::collections::BTreeMap::new(),
    });
    let id = client.submit(&command).unwrap();
    drop(command);
    let command_error = wait(&mut client, id).unwrap_err();
    assert_eq!(command_error.kind, sc_view::error::ErrorKind::ReadOnly);
    assert_eq!(command_error.message, "server is read-only");
    let id = client
        .submit(&Request::TimingQuery(TimingQuery {
            lease: lease.lease,
            key: lease.key,
            object: Some(object),
            limit: 8,
            cursor: None,
        }))
        .unwrap();
    let error = wait(&mut client, id).unwrap_err();
    assert_eq!(error.kind, sc_view::error::ErrorKind::Unavailable);
    assert_eq!(error.message, "method is unavailable");
    drop(client);
    let status = Command::new("/bin/kill")
        .arg("-TERM")
        .arg(server.0.id().to_string())
        .status()
        .unwrap();
    assert!(status.success());
    assert_eq!(server.0.wait().unwrap().code(), Some(143));
    assert!(!run.join("session.json").exists());
    assert!(!run.join("session.sock").exists());
}
