//! Source-backed checkpoint inspection acceptance.
use anyhow::{Context, Result, bail};
use sc_app::{
    BuildId, Registry,
    flow::{Flow, StepPath},
    view::serving::{CheckpointServer, ServeConfig, serve_checkpoint},
};
use sc_core::{
    geom::{Orient, Rect, sideways},
    id::{PinId, PortId},
};
use sc_db::{Db, Design, MasterRef, PlaceStatus, checkpoint::Reader};
use sc_view::timing::TimingUnavailable;
use sc_view::{
    ObjectId, ObjectKind, RequestId, ViewKey,
    client::{Client, ClientEvent, ClientShutdown, DisplayRequest, LocalTarget, ViewReply},
    limits::LimitConfig,
    request::{
        AcquireLatest, LayerKind, NetQuery, PropertiesQuery, Request, SearchQuery, TileQuery,
    },
    response::{
        Lease, Property, PropertyMaster, PropertyOrientation, PropertyPage, PropertyStatus,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[derive(Debug, PartialEq, Serialize)]
struct Mismatch {
    field: String,
    expected: serde_json::Value,
    actual: serde_json::Value,
}
impl std::fmt::Display for Mismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} mismatch: expected {}, actual {}",
            self.field, self.expected, self.actual
        )
    }
}
impl std::error::Error for Mismatch {}
fn same<T: Serialize + PartialEq>(field: &str, expected: &T, actual: &T) -> Result<(), Mismatch> {
    if expected == actual {
        return Ok(());
    }
    Err(Mismatch {
        field: field.into(),
        expected: json!(expected),
        actual: json!(actual),
    })
}
fn compare(
    key: ViewKey,
    expected: &PropertyPage,
    actual_key: ViewKey,
    actual: &PropertyPage,
) -> Result<(), Mismatch> {
    same("key", &key, &actual_key)?;
    same("object", &expected.object, &actual.object)?;
    let fields = |page: &PropertyPage| -> BTreeMap<String, Value> {
        page.properties
            .iter()
            .map(|p| {
                let value = json!(p);
                (
                    value["property"].as_str().unwrap_or("").into(),
                    value["value"].clone(),
                )
            })
            .collect()
    };
    let want = fields(expected);
    let got = fields(actual);
    for (field, value) in &want {
        same(field, value, got.get(field).unwrap_or(&Value::Null))?;
    }
    same("properties", &want, &got)?;
    same(
        "property_count",
        &expected.properties.len(),
        &actual.properties.len(),
    )
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Inputs {
    schema: u32,
    designs_manifest: String,
    synthesis_manifest: String,
    flow: String,
    library_pin: String,
    library_env: String,
    designs: Vec<String>,
    stages: Vec<String>,
}
fn validate_manifest(root: &Path, text: &str, flow: &str) -> Result<Inputs> {
    let manifest: Inputs = toml::from_str(text).context("invalid bench/view.toml")?;
    same("schema", &1, &manifest.schema)?;
    for (field, want, got) in [
        (
            "designs_manifest",
            "bench/designs.toml",
            manifest.designs_manifest.as_str(),
        ),
        (
            "synthesis_manifest",
            "bench/reference/synth.toml",
            manifest.synthesis_manifest.as_str(),
        ),
        ("flow", "bench/flows/view-ibex.toml", manifest.flow.as_str()),
        (
            "library_pin",
            "nix/sky130.nix",
            manifest.library_pin.as_str(),
        ),
        ("library_env", "SC_SKY130_HD", manifest.library_env.as_str()),
    ] {
        same(field, &want, &got)?;
    }
    same(
        "designs",
        &vec!["ibex-small", "cdc-fifo-gray"],
        &manifest
            .designs
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
    )?;
    same(
        "stages",
        &vec!["floorplan", "detailed", "check"],
        &manifest
            .stages
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
    )?;
    let reg = Registry::standard(&BuildId::from_parts("0.0.0", None, false)).map_err(diagnostic)?;
    let checked = Flow::parse(flow, &manifest.flow, &reg).map_err(diagnostic)?;
    let reference = Flow::parse(
        &std::fs::read_to_string(root.join("bench/flows/timing-correlate.toml"))?,
        "timing-correlate.toml",
        &reg,
    )
    .map_err(diagnostic)?;
    let paths = [
        "load",
        "netlist",
        "constraints",
        "floorplan",
        "global",
        "legalize",
        "detailed",
        "check",
    ];
    same(
        "flow.steps",
        &paths.to_vec(),
        &checked
            .steps
            .iter()
            .map(|s| s.path.as_str())
            .collect::<Vec<_>>(),
    )?;
    for step in &checked.steps {
        let original = reference
            .steps
            .iter()
            .find(|s| s.path == step.path)
            .context("reference step missing")?;
        same("flow.command", &original.command, &step.command)?;
        same("flow.params", &original.params, &step.params)?;
        if !step.enabled || !step.knobs.is_empty() || !step.pre.is_empty() || !step.post.is_empty()
        {
            bail!("view flow must use enabled reference steps without overrides or hooks");
        }
    }
    let pins = crate::ref_designs::pinned_designs(root)?;
    for name in &manifest.designs {
        let pin = pins
            .iter()
            .find(|d| &d.name == name)
            .context("view design missing from pinned inventory")?;
        validate_pin(root, pin)?;
    }
    Ok(manifest)
}
fn validate_pin(root: &Path, pin: &crate::ref_designs::Pinned) -> Result<()> {
    let nix = std::fs::read_to_string(root.join(&pin.source.nix))?;
    same(
        "source.commit",
        &crate::ref_designs::nix_rev(&nix),
        &Some(pin.source.commit.as_str()),
    )?;
    if pin.name == "ibex-small" {
        same("top", &"ibex_top", &pin.top.as_str())?;
        let manifest = pin
            .manifest
            .as_ref()
            .context("Ibex frontend manifest missing")?;
        same(
            "manifest.file",
            &"bench/frontend/ibex.toml",
            &manifest.file.as_str(),
        )?;
        same("manifest.id", &"ibex-small", &manifest.id.as_str())?;
        same(
            "sdc",
            &"bench/designs/ibex-small/ibex-small.sdc",
            &pin.sdc.as_str(),
        )?;
    }
    Ok(())
}
fn create_output(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::create_dir(path).with_context(|| {
        format!(
            "output {} must be new (already exists or cannot create)",
            path.display()
        )
    })
}
#[derive(Debug)]
struct DiagnosticError(sc_api::diag::Diagnostic);
impl std::fmt::Display for DiagnosticError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.0.code().as_str(), self.0.message)
    }
}
impl std::error::Error for DiagnosticError {}
fn diagnostic(d: sc_api::diag::Diagnostic) -> anyhow::Error {
    DiagnosticError(d).into()
}

fn load(path: &Path) -> Result<(Db, Value)> {
    let scratch = tempfile::tempdir()?;
    let reader = Reader::open_copy(path, scratch.path()).map_err(|e| diagnostic(e.into()))?;
    let db = Db::from_checkpoint(&reader, &sc_app::sections::section_registry())
        .map_err(|e| diagnostic(e.into()))?;
    let snapshot = db.snapshot();
    let d = &snapshot.design;
    let live = (0..d.insts.len())
        .filter(|&i| *d.insts.alive.get(i))
        .collect::<Vec<_>>();
    let placed = live
        .iter()
        .filter(|&&i| *d.insts.status.get(i) != PlaceStatus::Unplaced)
        .count();
    let libraries = d
        .libs
        .as_ref()
        .map(|set| {
            set.libs
                .iter()
                .map(|lib| Ok(json!({"path":lib.path,"sha256":sha256(Path::new(&lib.path))?})))
                .collect::<Result<Vec<_>>>()
        })
        .transpose()?;
    let details = json!({"path":path,"sha256":sha256(path)?,"source_hash":reader.hash().to_string(),"manifest_hash":reader.manifest_hash().to_string(),"tool":reader.tool_version(),"facts":reader.facts(),"top":d.top.map(|m|d.names.get(d.modules.name.get(m.raw()).raw()).to_string()),"generation":d.generation,"dbu_per_micron":d.libs.as_ref().map(|l|l.dbu_per_micron()),"die":d.die.map(rect),"core":{"availability":"unavailable","reason":"exact core is not stored in the checkpoint"},"instances":live.len(),"placed":placed,"unplaced":live.len()-placed,"libraries":libraries});
    Ok((db, details))
}
fn sha256(path: &Path) -> Result<String> {
    use std::fmt::Write as _;
    use std::io::Read as _;
    let mut file =
        std::fs::File::open(path).with_context(|| format!("cannot hash {}", path.display()))?;
    let mut hash = Sha256::new();
    let mut buffer = [0; 8192];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hash.update(&buffer[..count]);
    }
    let mut text = String::with_capacity(64);
    for byte in hash.finalize() {
        write!(&mut text, "{byte:02x}")?;
    }
    Ok(text)
}
fn rect(r: Rect) -> [i32; 4] {
    [r.lo.x, r.lo.y, r.hi.x, r.hi.y]
}
fn expected_instance(d: &Design, raw: u32) -> Result<(PropertyPage, Option<[i32; 4]>)> {
    let (master, size) = match *d.insts.master.get(raw) {
        MasterRef::Module(m) => (
            PropertyMaster::Module {
                raw: m.raw(),
                name: d.names.get(d.modules.name.get(m.raw()).raw()).to_string(),
            },
            None,
        ),
        MasterRef::LibCell(m) => {
            let libs = d.libs.as_ref().context("instance library missing")?;
            if m.raw() >= libs.cell_count() {
                bail!("instance master outside library");
            }
            let cell = libs.master(m);
            (
                PropertyMaster::LibraryCell {
                    raw: m.raw(),
                    name: cell.name.clone(),
                },
                Some(cell.size),
            )
        }
    };
    let status = *d.insts.status.get(raw);
    let orientation = *d.insts.orient.get(raw);
    let mut properties = vec![
        Property::Name(d.names.get(d.insts.name.get(raw).raw()).to_string()),
        Property::Master(master),
    ];
    let bounds = if status == PlaceStatus::Unplaced {
        None
    } else {
        let x = *d.insts.x.get(raw);
        let y = *d.insts.y.get(raw);
        properties.push(Property::Location { x, y });
        properties.push(Property::Orientation(match orientation {
            Orient::N => PropertyOrientation::N,
            Orient::S => PropertyOrientation::S,
            Orient::E => PropertyOrientation::E,
            Orient::W => PropertyOrientation::W,
            Orient::FN => PropertyOrientation::Fn,
            Orient::FS => PropertyOrientation::Fs,
            Orient::FE => PropertyOrientation::Fe,
            Orient::FW => PropertyOrientation::Fw,
        }));
        size.map(|s| -> Result<[i32; 4]> {
            let (width, height) = if sideways(orientation) {
                (s.y, s.x)
            } else {
                (s.x, s.y)
            };
            Ok([
                x,
                y,
                x.checked_add(width).context("instance x bounds overflow")?,
                y.checked_add(height)
                    .context("instance y bounds overflow")?,
            ])
        })
        .transpose()?
    };
    properties.push(Property::Status(match status {
        PlaceStatus::Unplaced => PropertyStatus::Unplaced,
        PlaceStatus::Placed => PropertyStatus::Placed,
        PlaceStatus::Fixed => PropertyStatus::Fixed,
    }));
    Ok((
        PropertyPage {
            object: ObjectId {
                kind: ObjectKind::Instance,
                raw,
            },
            geometry: bounds.map_or(
                sc_view::response::ObjectGeometry::Unavailable {
                    reason: if size.is_none() {
                        sc_view::response::GeometryUnavailable::AggregateUnavailable
                    } else {
                        sc_view::response::GeometryUnavailable::Unplaced
                    },
                },
                |bounds| sc_view::response::ObjectGeometry::Available { bounds },
            ),
            properties,
        },
        bounds,
    ))
}

/// This owner runs outside the UI loop and joins both owned workers on every exit.
struct Inspection {
    client: Client,
    proxy: Option<ClientShutdown>,
    server: ServerOwner,
}
struct ServerOwner(Option<CheckpointServer>);
impl ServerOwner {
    fn finish(&mut self) -> Result<()> {
        if let Some(server) = self.0.take() {
            server.join()?;
        }
        Ok(())
    }
}
impl Drop for ServerOwner {
    fn drop(&mut self) {
        if let Err(error) = self.finish() {
            eprintln!("checkpoint server cleanup: {error:#}");
        }
    }
}
impl Inspection {
    fn start(checkpoint: &Path, sc: &Path, run: &Path, config: ServeConfig) -> Result<Self> {
        let limits = config.limits.clone();
        let server = ServerOwner(Some(
            serve_checkpoint(checkpoint, run, config).map_err(|e| diagnostic(e.diagnostic()))?,
        ));
        let mut client = Client::connect_local(
            LocalTarget {
                executable: sc.into(),
                run: run.into(),
            },
            limits,
        )?;
        let proxy = client.take_shutdown();
        Ok(Self {
            client,
            proxy,
            server,
        })
    }
    fn finish(&mut self) -> Result<()> {
        let proxy = self
            .proxy
            .take()
            .map(ClientShutdown::finish)
            .transpose()
            .map_err(anyhow::Error::msg);
        let server = self.server.finish();
        proxy?;
        server?;
        Ok(())
    }
}
impl Drop for Inspection {
    fn drop(&mut self) {
        if let Err(error) = self.finish() {
            eprintln!("checkpoint inspection cleanup: {error:#}");
        }
    }
}
#[allow(
    clippy::disallowed_methods,
    reason = "wall time bounds local protocol readiness, outside design results"
)]
fn wait(client: &mut Client, id: RequestId) -> Result<ViewReply> {
    // A query has the server's own deadline. This guard also bounds a failed proxy/hello.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let mut events = client.poll();
        if events.len() > 1 {
            bail!("multiple replies for sequential acceptance request: {events:?}");
        }
        if let Some(event) = events.pop() {
            match event {
                ClientEvent::Response { request, reply } if request == id => {
                    return reply
                        .map_err(|e| anyhow::Error::new((*e).clone()))
                        .context("view response");
                }
                ClientEvent::Disconnected(error) => {
                    return Err(anyhow::Error::new((*error).clone()).context("view disconnected"));
                }
                event @ ClientEvent::Response { .. } => bail!("unexpected view event: {event:?}"),
            }
        }
        if Instant::now() >= deadline {
            bail!("view request {} exceeded helper timeout_ms=10000", id.0);
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}
fn query(client: &mut Client, display: &DisplayRequest, request: &Request) -> Result<ViewReply> {
    let id = client.submit(request)?;
    let reply = wait(client, id)?;
    if !client.accept(display, id, &reply) {
        bail!("real client refused current full view identity");
    }
    same(
        "key",
        &display.key,
        &reply.key().context("query omitted view key")?,
    )?;
    let mut stale = *display;
    stale.key.session.0[0] ^= 1;
    if client.accept(&stale, id, &reply) {
        bail!("real client accepted stale session identity");
    }
    client.release_completed(id);
    Ok(reply)
}
fn properties(
    client: &mut Client,
    display: &DisplayRequest,
    lease: &Lease,
    object: ObjectId,
) -> Result<PropertyPage> {
    let mut request = PropertiesQuery {
        lease: lease.lease,
        key: lease.key,
        object,
        limit: 2,
        cursor: None,
    };
    let mut properties = Vec::new();
    let mut geometry = None;
    loop {
        let ViewReply::Properties(page) =
            query(client, display, &Request::PropertiesQuery(request.clone()))?
        else {
            bail!("expected properties reply");
        };
        same("object", &object, &page.data.object)?;
        if let Some(previous) = geometry {
            same("properties.geometry", &previous, &page.data.geometry)?;
        }
        geometry = Some(page.data.geometry);
        properties.extend(page.data.properties.clone());
        same(
            "properties.truncated",
            &page.next.is_some(),
            &page.truncated,
        )?;
        if page.next.is_none() {
            break;
        }
        if page.next == request.cursor {
            bail!("properties cursor did not advance");
        }
        request.cursor.clone_from(&page.next);
    }
    Ok(PropertyPage {
        object,
        geometry: geometry.context("properties geometry missing")?,
        properties,
    })
}
fn inspect_selected(
    client: &mut Client,
    display: &DisplayRequest,
    lease: &Lease,
    d: &Design,
) -> Result<Vec<Value>> {
    let live = (0..d.insts.len())
        .filter(|&i| *d.insts.alive.get(i))
        .collect::<Vec<_>>();
    if live.is_empty() {
        bail!("checkpoint contains no live instances");
    }
    let mut selected = vec![live[0], live[live.len() / 2], live[live.len() - 1]];
    selected.sort_unstable();
    selected.dedup();
    let mut observations = Vec::new();
    for raw in selected {
        let (expected, bounds) = expected_instance(d, raw)?;
        let name = d.names.get(d.insts.name.get(raw).raw()).to_string();
        let mut search = SearchQuery {
            lease: lease.lease,
            key: lease.key,
            text: name,
            limit: 256,
            cursor: None,
        };
        let mut found = false;
        loop {
            let ViewReply::Search(page) =
                query(client, display, &Request::SearchQuery(search.clone()))?
            else {
                bail!("expected search reply");
            };
            for object in &page.data {
                if object.object == expected.object {
                    same("search.name", &search.text, &object.name)?;
                    if let Some(bounds) = bounds {
                        same(
                            "search.geometry",
                            &json!({"availability":"available","bounds":bounds}),
                            &json!(object.geometry),
                        )?;
                    }
                    found = true;
                }
            }
            same("search.truncated", &page.next.is_some(), &page.truncated)?;
            if page.next.is_none() {
                break;
            }
            if page.next == search.cursor {
                bail!("search cursor did not advance");
            }
            search.cursor.clone_from(&page.next);
        }
        if !found {
            bail!("search omitted source instance {}", expected.object.raw);
        }
        let actual = properties(client, display, lease, expected.object)?;
        compare(lease.key, &expected, display.key, &actual)?;
        let geometry = if let Some(bounds) = bounds {
            let area = Rect {
                lo: sc_core::geom::Point {
                    x: bounds[0],
                    y: bounds[1],
                },
                hi: sc_core::geom::Point {
                    x: bounds[2],
                    y: bounds[3],
                },
            };
            let ViewReply::Tile(tile) = query(
                client,
                display,
                &Request::TileQuery(TileQuery {
                    bounds: sc_view::request::TileBounds::Clipped,
                    lease: lease.lease,
                    key: lease.key,
                    rect: area,
                    lod: 2,
                    min_area: 0,
                    layers: vec![LayerKind::Instances],
                    max_records: 65536,
                }),
            )?
            else {
                bail!("expected tile reply");
            };
            let record = tile
                .records
                .iter()
                .find(|r| r.layer == LayerKind::Instances && r.object == Some(expected.object))
                .context("tile omitted selected instance")?;
            same("tile.bounds", &bounds, &record.coordinates)?;
            json!({"availability":"available","bounds":record.coordinates,"object":record.object,"key":tile.key})
        } else {
            json!({"availability":"unavailable","reason":if *d.insts.status.get(raw)==PlaceStatus::Unplaced {"unplaced"}else{"missing physical master"}})
        };
        observations
            .push(json!({"key":lease.key,"expected":expected,"actual":actual,"geometry":geometry}));
    }
    Ok(observations)
}
fn expected_endpoints(d: &Design, net: u32) -> BTreeMap<ObjectId, Value> {
    let mut expected = BTreeMap::new();
    for raw in 0..d.pins.len() {
        let owner = d.pins.inst.get(raw).raw();
        if *d.pins.alive.get(raw)
            && *d.insts.alive.get(owner)
            && d.pins.net.get(raw).is_some_and(|n| n.raw() == net)
        {
            expected.insert(ObjectId{kind:ObjectKind::Pin,raw},json!({"owner":ObjectId{kind:ObjectKind::Instance,raw:owner},"name":d.names.get(d.pins.port.get(raw).raw()).to_string(),"bit":d.pins.bit_of(PinId::new(raw)),"net":ObjectId{kind:ObjectKind::Net,raw:net}}));
        }
    }
    for raw in 0..d.ports.len() {
        if *d.ports.alive.get(raw)
            && d.ports
                .net_of(PortId::new(raw))
                .is_some_and(|n| n.raw() == net)
        {
            expected.insert(ObjectId{kind:ObjectKind::Port,raw},json!({"owner":ObjectId{kind:ObjectKind::Module,raw:d.ports.module.get(raw).raw()},"name":d.names.get(d.ports.name.get(raw).raw()).to_string(),"bit":d.ports.bit_of(PortId::new(raw)),"net":ObjectId{kind:ObjectKind::Net,raw:net}}));
        }
    }
    expected
}
fn inspect_net(
    client: &mut Client,
    display: &DisplayRequest,
    lease: &Lease,
    d: &Design,
) -> Result<Value> {
    let chosen = (0..d.nets.len())
        .filter(|&raw| *d.nets.alive.get(raw))
        .find_map(|raw| {
            let endpoints = expected_endpoints(d, raw);
            (endpoints.len() >= 2).then_some((raw, endpoints))
        });
    let Some((raw, expected)) = chosen else {
        return Ok(
            json!({"availability":"unavailable","reason":"no raw net with at least two live endpoints"}),
        );
    };
    let net = ObjectId {
        kind: ObjectKind::Net,
        raw,
    };
    let mut request = NetQuery {
        lease: lease.lease,
        key: lease.key,
        net,
        limit: 256,
        cursor: None,
    };
    let mut endpoints = Vec::new();
    let mut pages = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    loop {
        let ViewReply::Net(page) = query(client, display, &Request::NetQuery(request.clone()))?
        else {
            bail!("expected net reply");
        };
        same("net", &net, &page.data.net)?;
        same(
            "net.total_endpoints",
            &(expected.len() as u64),
            &page.data.total_endpoints,
        )?;
        for endpoint in &page.data.endpoints {
            if !seen.insert(endpoint.object) {
                bail!("net repeated endpoint {:?}", endpoint.object);
            }
            let source=expected.get(&endpoint.object).context("net returned endpoint absent from raw checkpoint net; boundary joining needs explicit acceptance support")?;
            let actual = json!({"owner":endpoint.owner,"name":endpoint.name,"bit":endpoint.bit,"net":endpoint.net});
            same("net.endpoint", source, &actual)?;
            endpoints.push(endpoint.clone());
        }
        pages.push(
            json!({"key":page.key,"truncated":page.truncated,"next":page.next,"net":page.data}),
        );
        same("net.truncated", &page.next.is_some(), &page.truncated)?;
        if page.next.is_none() {
            break;
        }
        if page.next == request.cursor {
            bail!("net cursor did not advance");
        }
        request.cursor.clone_from(&page.next);
    }
    same("net.endpoint_count", &expected.len(), &seen.len())?;
    Ok(
        json!({"availability":"available","object":net,"name":d.names.get(d.nets.name.get(raw).raw()).to_string(),"key":lease.key,"endpoints":endpoints,"pages":pages}),
    )
}
#[allow(
    clippy::disallowed_methods,
    reason = "startup and initial indexing measurements are acceptance evidence, outside design data"
)]
#[allow(
    clippy::too_many_lines,
    reason = "one acceptance procedure checks coherent source and view observations"
)]
fn inspect_checkpoint(checkpoint: &Path, sc: &Path) -> Result<Value> {
    let (db, details) = load(checkpoint)?;
    let (config, notes) = ServeConfig::resolve(LimitConfig::default(), None, None)?;
    let limits = config.limits.clone();
    let private = tempfile::Builder::new().prefix("scv-").tempdir_in("/tmp")?;
    let started = Instant::now();
    let mut inspection = Inspection::start(checkpoint, sc, private.path(), config)?;
    let session = inspection
        .server
        .0
        .as_ref()
        .context("owned server missing")?
        .session();
    let startup_ms = started.elapsed().as_millis();
    let result = (|| {
        let client = &mut inspection.client;
        let ViewReply::Hello(hello) = wait(client, RequestId(1))? else {
            bail!("expected initial hello");
        };
        same("session", &session, &hello.status.session)?;
        let key = hello
            .status
            .key
            .context("published checkpoint has no view")?;
        same("hello.session", &session, &key.session)?;
        same(
            "generation",
            &db.snapshot().design.generation,
            &key.generation,
        )?;
        same("epoch", &0, &key.epoch)?;
        same("revision", &0, &key.revision)?;
        let acquire = client.submit(&Request::AcquireLatest(AcquireLatest {}))?;
        let ViewReply::Lease(lease) = wait(client, acquire)? else {
            bail!("expected lease");
        };
        same("key", &key, &lease.key)?;
        let lease = (*lease).clone();
        client.release_completed(acquire);
        let display = client.begin_view(lease.clone());
        let d = db.snapshot().design;
        let index_started = Instant::now();
        let die = if let Some(area) = d.die {
            let ViewReply::Tile(tile) = query(
                client,
                &display,
                &Request::TileQuery(TileQuery {
                    bounds: sc_view::request::TileBounds::Clipped,
                    lease: lease.lease,
                    key,
                    rect: area,
                    lod: 0,
                    min_area: 0,
                    layers: vec![LayerKind::Die],
                    max_records: 1,
                }),
            )?
            else {
                bail!("expected die tile");
            };
            let record = tile
                .records
                .iter()
                .find(|r| r.layer == LayerKind::Die)
                .context("tile omitted checkpoint die")?;
            same("die", &rect(area), &record.coordinates)?;
            json!({"bounds":record.coordinates,"key":tile.key})
        } else {
            json!({"availability":"unavailable","reason":"die absent from checkpoint"})
        };
        let initial_tile_ms = index_started.elapsed().as_millis();
        let selected = inspect_selected(client, &display, &lease, &d)?;
        let net = inspect_net(client, &display, &lease, &d)?;
        let ViewReply::Timing(timing) = query(
            client,
            &display,
            &Request::TimingQuery(sc_view::timing::TimingQuery {
                lease: lease.lease,
                key,
                query: sc_view::timing::TimingRequest::Availability,
            }),
        )?
        else {
            bail!("expected typed timing availability");
        };
        let mut expected_reasons = Vec::new();
        if d.constraints.cmds.is_empty() {
            expected_reasons.push(TimingUnavailable::MissingConstraints);
        }
        if d.libs.is_none() {
            expected_reasons.push(TimingUnavailable::MissingLibrary);
        }
        expected_reasons.push(TimingUnavailable::MissingConfiguration);
        same("timing.key", &key, &timing.key)?;
        same("timing.reasons", &expected_reasons, &timing.data.reasons)?;
        let timing_availability = serde_json::to_value(&*timing)?;
        Ok(
            json!({"checkpoint":details,"key":key,"die":die,"selected":selected,"net":net,"timing_availability":timing_availability,"policy_notes":notes,"limits":limits,"helper_policy":{"timeout_ms":10000,"poll_ms":1,"selection":"first, middle and last live instance in ID order","property_page_limit":2,"search_page_limit":256,"net_page_limit":256},"startup_ms":startup_ms,"initial_tile_ms":initial_tile_ms,"stale_session_rejected":true,"timing_path":{"availability":"unavailable","reason":"bounded timing analysis is unsupported"}}),
        )
    })();
    let cleanup = inspection.finish();
    let mut result = result?;
    cleanup?;
    result["cleanup"] = json!({"proxy_reaped":true,"server_joined":true});
    Ok(result)
}
fn native_expectations(observed: &Value) -> Value {
    let selected = observed["selected"].as_array().map(|objects| {
        objects
            .iter()
            .map(|object| json!({"page":object["expected"],"bounds":object["geometry"]["bounds"]}))
            .collect::<Vec<_>>()
    });
    let net=(&observed["net"]["availability"]=="available").then(|| {
        let endpoints=observed["net"]["endpoints"].as_array();
        let bounded=endpoints.map(|items|items.iter().take(256).map(|e|json!({"object":e["object"],"owner":e["owner"],"net":e["net"],"name":e["name"],"bit":e["bit"]})).collect::<Vec<_>>());
        json!({"object":observed["net"]["object"],"name":observed["net"]["name"],"total_endpoints":endpoints.map(Vec::len),"endpoints":bounded})
    });
    json!({"schema":1,"checkpoint":observed["checkpoint"]["path"],"sha256":observed["checkpoint"]["sha256"],"source_hash":observed["checkpoint"]["source_hash"],"top":observed["checkpoint"]["top"],"die":observed["checkpoint"]["die"],"selected":selected,"net":net})
}

/// Compare the captured live scene with the accepted checkpoint through the app registry.
pub fn verify_live_capture(capture: &Path, work: &Path) -> Result<()> {
    verify_live_capture_at(capture, work, &capture.with_extension("independent.json"))
}
/// Verify native Console results and geometry against independently loaded sources.
#[allow(
    clippy::too_many_lines,
    reason = "one native source-bound verifier keeps complete report, geometry and policy receipt checks together"
)]
pub fn verify_console_capture(capture: &Path, work: Option<&Path>) -> Result<()> {
    let metadata: Value = serde_json::from_slice(&std::fs::read(capture.with_extension("json"))?)?;
    let source = &metadata["source"];
    same(
        "native.console.input_path",
        &json!("actual native TextEdit and Run/Enter via raw_input_hook"),
        &source["console"]["input_path"],
    )?;
    let state = source["state"]
        .as_str()
        .context("Console capture omitted state")?;
    let checkpoint = Path::new(
        source["source_checkpoint"]
            .as_str()
            .context("Console source checkpoint missing")?,
    );
    let (db, details) = load(checkpoint)?;
    let snapshot = db.snapshot();
    let properties: PropertyPage = serde_json::from_value(source["accepted_properties"].clone())?;
    let (expected, bounds) = expected_instance(&snapshot.design, properties.object.raw)?;
    same("native.console.source_properties", &expected, &properties)?;
    let geometry = source["accepted_geometry"]
        .as_array()
        .context("Console geometry missing")?;
    let source_count = if state.starts_with("observations") {
        (0..snapshot.design.insts.len())
            .filter(|&raw| *snapshot.design.insts.alive.get(raw))
            .count()
    } else {
        20
    };
    same(
        "native.console.instance_count",
        &source_count,
        &geometry.len(),
    )?;
    verify_source_instance_ids(&snapshot.design, geometry)?;
    for record in geometry {
        let object: ObjectId = serde_json::from_value(record["object"].clone())?;
        let (_, want) = expected_instance(&snapshot.design, object.raw)?;
        same(
            "native.console.source_bounds",
            &json!(want),
            &record["bounds"],
        )?;
    }
    let mut evidence = json!({"state":state,"source":details,"source_properties":expected,"bounds":bounds,"instances_verified":geometry.len(),"console":source["console"]});
    if state == "metrics-report" {
        let visible_rows = crate::view_metrics::verify(source)?;
        let completion: Value =
            serde_json::from_slice(&std::fs::read(capture.with_extension("completion.json"))?)?;
        same(
            "native.metrics.source_hash_before",
            &json!("616084a080146840b983c2a7c274a1f840ec6cf35d3b6f359c0f8cb117f712c9"),
            &completion["source"]["sha256_before"],
        )?;
        same(
            "native.metrics.source_hash_after",
            &completion["source"]["sha256_before"],
            &completion["source"]["sha256_after"],
        )?;
        evidence["metrics"] = source["metrics"].clone();
        evidence["metrics"]["verified_visible_name_value_rows"] = json!(visible_rows);
    }
    if state.starts_with("observations") {
        let raw = source["console"]["raw_report"]
            .as_str()
            .context("Observation fixture omitted complete Console report")?;
        let report: Value = serde_json::from_str(raw)?;
        let diagnostics = report["data"]["diagnostics"]
            .as_array()
            .context("Observation fixture omitted full diagnostics")?;
        anyhow::ensure!(
            diagnostics
                .iter()
                .any(|diagnostic| diagnostic["code"] == "IO0002"
                    && diagnostic["severity"] == "error"
                    && diagnostic["message"]
                        .as_str()
                        .is_some_and(|message| message.contains("missing-output-parent/out.def"))),
            "Observation fixture has no actual IO0002 error for its missing output parent"
        );
        let work = work.context("Observation fixture requires owned retained WORK")?;
        anyhow::ensure!(
            !work.join("missing-output-parent").exists(),
            "Observation fixture created its deliberately absent output parent"
        );
        if state != "observations-console" {
            let painted = source["observations"]["painted"]
                .as_array()
                .context("Observation capture omitted painted Diagnostics")?;
            let current = source["observations"]["current_painted_before_scroll"]
                .as_array()
                .context("Observation capture omitted actual current fields")?;
            anyhow::ensure!(
                current.iter().any(|text| text == "State: Failed")
                    && current.iter().any(|text| text == "io.write_def.s1")
                    && current.iter().any(|text| text
                        .as_str()
                        .and_then(|text| text.strip_prefix("Attempt: "))
                        .and_then(|text| text.parse::<u64>().ok())
                        .is_some_and(|attempt| attempt > 0)),
                "Observation capture omitted actual failed attempt/source label"
            );
            if state != "observations-gap" {
                anyhow::ensure!(
                    painted.iter().any(|text| text
                        .as_str()
                        .is_some_and(|text| text.starts_with("IO0002 · declared error")))
                        && painted
                            .iter()
                            .any(|text| text == "Policy final · reported error")
                        && painted.iter().any(|text| text
                            .as_str()
                            .is_some_and(|text| text.starts_with("session ")
                                && text.contains(" · diagnostic ")))
                        && painted.iter().any(|text| text
                            .as_str()
                            .is_some_and(|text| text.starts_with("First observation "))),
                    "Observation Diagnostics omitted actual IO0002 policy final"
                );
            }
            if state == "observations-gap" {
                anyhow::ensure!(
                    painted.iter().any(|text| text
                        .as_str()
                        .and_then(
                            |text| text.strip_prefix("Observation history unavailable: sequences ")
                        )
                        .and_then(|range| range.split_once(" through "))
                        .and_then(|(first, last)| Some((
                            first.parse::<u64>().ok()?,
                            last.parse::<u64>().ok()?
                        )))
                        .is_some_and(|(first, last)| first > 0 && last >= first)),
                    "Observation retention fixture omitted its actual gap"
                );
            }
        }
        evidence["observations"] = source["observations"].clone();
    }
    if state == "query" || state == "paused" {
        let raw = source["console"]["raw_report"]
            .as_str()
            .context("Console omitted real raw terminal report")?;
        let report: Value = serde_json::from_str(raw)?;
        same(
            "native.console.report_availability",
            &json!("available"),
            &report["availability"],
        )?;
        if state == "query" {
            same(
                "native.console.query_instances",
                &json!(20),
                &report["data"]["output"]["insts"],
            )?;
        }
        if state == "paused" {
            same(
                "native.console.command_cells",
                &json!(20),
                &report["data"]["output"]["cells"],
            )?;
            let work = work.context("Paused Console capture requires retained WORK")?;
            let step = StepPath::parse("session_command.c1").map_err(diagnostic)?;
            let accepted = sc_app::store::resolve_step(work, &step).map_err(diagnostic)?;
            let (accepted_db, accepted_details) = load(&accepted)?;
            let accepted_snapshot = accepted_db.snapshot();
            let mut changed = 0;
            for record in geometry {
                let object: ObjectId = serde_json::from_value(record["object"].clone())?;
                let (_, want) = expected_instance(&accepted_snapshot.design, object.raw)?;
                if json!(want) != record["bounds"] {
                    changed += 1;
                }
            }
            anyhow::ensure!(
                changed > 0,
                "accepted placement changed no independently loaded coordinates"
            );
            evidence["accepted_checkpoint"] = accepted_details;
            evidence["changed_source_instances"] = json!(changed);
        }
    }
    std::fs::write(
        capture.with_extension("independent.json"),
        serde_json::to_vec_pretty(&evidence)?,
    )?;
    println!(
        "Native Console capture matches {source_count} source instances and exact selected properties."
    );
    Ok(())
}
fn verify_live_capture_at(capture: &Path, work: &Path, evidence_path: &Path) -> Result<()> {
    let metadata: Value = serde_json::from_slice(&std::fs::read(capture.with_extension("json"))?)?;
    let source = &metadata["source"];
    let properties: PropertyPage = serde_json::from_value(source["accepted_properties"].clone())?;
    let completion: Value =
        serde_json::from_slice(&std::fs::read(capture.with_extension("completion.json"))?)?;
    let terminals = completion["terminals"]
        .as_array()
        .context("live completion omitted accepted commands")?;
    let state = source["state"].as_str().unwrap_or("ready");
    let sequence = if state == "paused" {
        terminals
            .iter()
            .position(|terminal| terminal["command"] == "place.global")
            .context("paused capture has no accepted placement")?
            + 1
    } else {
        terminals.len()
    };
    let path = if state == "unavailable" {
        PathBuf::from(
            source["source_checkpoint"]
                .as_str()
                .context("refused update omitted original checkpoint")?,
        )
    } else {
        let step = StepPath::parse(&format!("session_command.c{sequence}")).map_err(diagnostic)?;
        sc_app::store::resolve_step(work, &step).map_err(diagnostic)?
    };
    let (db, details) = load(&path)?;
    let snapshot = db.snapshot();
    let (expected, bounds) = expected_instance(&snapshot.design, properties.object.raw)?;
    same("native.live.properties", &expected, &properties)?;
    let captured = source["accepted_geometry"]
        .as_array()
        .context("capture omitted accepted geometry")?;
    same("native.live.instance_count", &20, &captured.len())?;
    verify_source_instance_ids(&snapshot.design, captured)?;
    for record in captured {
        let object: ObjectId = serde_json::from_value(record["object"].clone())?;
        let (_, want) = expected_instance(&snapshot.design, object.raw)?;
        same("native.live.bounds", &json!(want), &record["bounds"])?;
    }
    let evidence = json!({"checkpoint":details,"command_sequence":sequence,"state":state,"object":properties.object,"properties":expected,"bounds":bounds,"instances_verified":captured.len()});
    std::fs::write(evidence_path, serde_json::to_vec_pretty(&evidence)?)?;
    println!(
        "Native live capture independently matches 20 accepted source instances and exact selected properties."
    );
    Ok(())
}
fn verify_source_instance_ids(design: &Design, captured: &[Value]) -> Result<()> {
    let expected = (0..design.insts.len())
        .filter(|&raw| *design.insts.alive.get(raw))
        .map(|raw| ObjectId {
            kind: ObjectKind::Instance,
            raw,
        });
    verify_instance_ids(expected, captured)
}
fn verify_instance_ids(expected: impl Iterator<Item = ObjectId>, captured: &[Value]) -> Result<()> {
    let expected = expected.collect::<std::collections::BTreeSet<_>>();
    let mut actual = std::collections::BTreeSet::new();
    for record in captured {
        let object: ObjectId = serde_json::from_value(record["object"].clone())?;
        anyhow::ensure!(
            object.kind == ObjectKind::Instance,
            "native geometry identity is not an Instance"
        );
        anyhow::ensure!(
            actual.insert(object),
            "native capture repeats an instance identity"
        );
    }
    anyhow::ensure!(
        expected == actual,
        "native captured instance identities differ from the source"
    );
    Ok(())
}

#[derive(clap::Args)]
pub struct Options {
    /// A pinned design to generate; needs the reference synthesis environment.
    #[arg(
        long,
        required_unless_present = "checkpoint",
        conflicts_with = "checkpoint"
    )]
    design: Option<String>,
    /// Validate this explicit checkpoint only. Does not qualify any pinned design.
    #[arg(long, conflicts_with = "design")]
    checkpoint: Option<PathBuf>,
    /// New evidence directory. Existing files and directories are rejected.
    #[arg(long)]
    output: PathBuf,
    /// Explicit companion executable. If omitted, build the existing release companion.
    #[arg(long)]
    sc: Option<PathBuf>,
}
pub fn run(root: &Path, options: &Options) -> Result<()> {
    let manifest_text = std::fs::read_to_string(root.join("bench/view.toml"))?;
    let flow = std::fs::read_to_string(root.join("bench/flows/view-ibex.toml"))?;
    let manifest = validate_manifest(root, &manifest_text, &flow)?;
    create_output(&options.output)?;
    let output = options.output.canonicalize()?;
    let result = run_inner(root, options, &manifest, &flow, &output);
    if let Err(error) = &result {
        let diagnostic = error
            .chain()
            .find_map(|cause| cause.downcast_ref::<DiagnosticError>())
            .map(|e| &e.0);
        let mismatch = error
            .chain()
            .find_map(|cause| cause.downcast_ref::<Mismatch>());
        let view_error = error
            .chain()
            .find_map(|cause| cause.downcast_ref::<sc_view::error::ViewError>());
        std::fs::write(
            output.join("failure.json"),
            serde_json::to_vec_pretty(
                &json!({"error":format!("{error:#}"),"diagnostic":diagnostic,"mismatch":mismatch,"view_error":view_error,"qualified":false}),
            )?,
        )?;
    }
    result
}
fn companion(root: &Path, explicit: Option<&Path>) -> Result<PathBuf> {
    if let Some(path) = explicit {
        return path
            .canonicalize()
            .with_context(|| format!("cannot open explicit companion {}", path.display()));
    }
    eprintln!("note: no --sc supplied; building the existing release companion");
    crate::ref_designs::sc_binary(root)
}
#[allow(
    clippy::too_many_lines,
    reason = "one evidence transaction preserves pinned input provenance and every generated stage on failure"
)]
fn run_inner(
    root: &Path,
    options: &Options,
    manifest: &Inputs,
    flow: &str,
    output: &Path,
) -> Result<()> {
    if let Some(checkpoint) = &options.checkpoint {
        let checkpoint = checkpoint.canonicalize()?;
        let sc = companion(root, options.sc.as_deref())?;
        let mut observations = inspect_checkpoint(&checkpoint, &sc)?;
        observations["mode"] = json!("checkpoint_only");
        observations["qualification"] = json!({"qualified":false,"reason":"explicit checkpoint validation has no pinned-design synthesis provenance or native review"});
        observations["companion"] = json!({"path":sc,"sha256":sha256(&sc)?});
        write_json(
            &output.join("native-expectations.json"),
            &native_expectations(&observations),
        )?;
        write_json(&output.join("observations.json"), &observations)?;
        return Ok(());
    }
    let name = options
        .design
        .as_ref()
        .context("--design or --checkpoint is required")?;
    if !manifest.designs.contains(name) {
        bail!("{name} is not a view design in bench/view.toml");
    }
    let pins = crate::ref_designs::pinned_designs(root)?;
    let pin = pins
        .iter()
        .find(|p| &p.name == name)
        .context("pinned design missing")?;
    let design_dir = root.join("out/designs").join(name);
    let netlist = design_dir.join("netlist.v");
    let mut synthesis = json!({"availability":"unavailable","reason":"reused mapped netlist has no retained synthesis invocation in this evidence directory"});
    if !netlist.is_file() {
        // Validate external capability before invoking a helper that builds release sc.
        for variable in [
            &pin.source.env,
            "SC_YOSYS",
            "SC_KEPLER",
            "SC_OPENSTA",
            "SC_SKY130_HD",
        ] {
            if std::env::var_os(variable).is_none() {
                bail!(
                    "{variable} is not set; pinned synthesis requires the reference environment or genuine generated inputs"
                );
            }
        }
        if design_dir.exists() {
            bail!("refusing synthesis over existing {}", design_dir.display());
        }
        let result = std::process::Command::new(std::env::current_exe()?)
            .args(["bench", "ref-synth", "--design", name])
            .current_dir(root)
            .output()?;
        std::fs::write(output.join("synthesis.stdout.log"), &result.stdout)?;
        std::fs::write(output.join("synthesis.stderr.log"), &result.stderr)?;
        if !result.status.success() {
            bail!(
                "existing ref-synth helper failed: {}; see synthesis logs",
                result.status
            );
        }
        synthesis = json!({"availability":"available","command":["cargo","xtask","bench","ref-synth","--design",name],"stdout_sha256":sha256(&output.join("synthesis.stdout.log"))?,"stderr_sha256":sha256(&output.join("synthesis.stderr.log"))?,"verdict":"see retained exact helper output; command success alone is not an equivalence proof"});
    }
    let sc = companion(root, options.sc.as_deref())?;
    let hd = std::env::var_os(&manifest.library_env).with_context(|| {
        format!(
            "{} is required to rebuild the pinned compiled library",
            manifest.library_env
        )
    })?;
    let sclib = crate::ref_designs::build_sclib(root, Path::new(&hd), &sc)?.canonicalize()?;
    let netlist = netlist.canonicalize()?;
    let sdc = root.join(&pin.sdc).canonicalize()?;
    let input = output.join("in");
    std::fs::create_dir(&input)?;
    for (source, name) in [
        (&sclib, "design.sclib"),
        (&netlist, "netlist.v"),
        (&sdc, "design.sdc"),
    ] {
        std::os::unix::fs::symlink(source, input.join(name))?;
    }
    // Store the intentional absolute library path in every generated checkpoint.
    let flow = flow.replace(
        "\"in/design.sclib\"",
        &toml::Value::String(sclib.to_string_lossy().into_owned()).to_string(),
    );
    let generated_flow = output.join("flow.toml");
    std::fs::write(&generated_flow, flow)?;
    let result = std::process::Command::new(&sc)
        .args(["flow", "run"])
        .arg(&generated_flow)
        .args(["--run-dir", "run"])
        .current_dir(output)
        .output()?;
    std::fs::write(output.join("flow.stdout.log"), &result.stdout)?;
    std::fs::write(output.join("flow.stderr.log"), &result.stderr)?;
    if !result.status.success() {
        bail!("placement flow failed: {}; see flow logs", result.status);
    }
    let mut stages = Vec::new();
    for stage in &manifest.stages {
        let step = StepPath::parse(stage).map_err(diagnostic)?;
        let checkpoint =
            sc_app::store::resolve_step(&output.join("run"), &step).map_err(diagnostic)?;
        let mut observations = inspect_checkpoint(&checkpoint, &sc)?;
        observations["stage"] = json!(stage);
        write_json(
            &output.join(format!("{stage}-native-expectations.json")),
            &native_expectations(&observations),
        )?;
        write_json(&output.join(format!("{stage}.json")), &observations)?;
        stages.push(observations);
    }
    let mut inputs = BTreeMap::new();
    for path in [
        "bench/view.toml",
        &manifest.designs_manifest,
        &manifest.synthesis_manifest,
        &manifest.library_pin,
        &manifest.flow,
        &pin.source.nix,
        &pin.sdc,
        "bench/reference/synth.ys",
        "bench/reference/golden.ys",
        "bench/reference/ibex/prim_clock_gating.sv",
    ] {
        inputs.insert(
            path.to_string(),
            json!({"path":root.join(path),"sha256":sha256(&root.join(path))?}),
        );
    }
    if let Some(frontend) = &pin.manifest {
        inputs.insert(
            frontend.file.clone(),
            json!({"path":root.join(&frontend.file),"sha256":sha256(&root.join(&frontend.file))?}),
        );
    }
    let observations = json!({"mode":"pinned_placement","design":name,"top":pin.top,"source":{"repository":pin.source.repository,"commit":pin.source.commit,"licence":pin.source.licence},"inputs":inputs,"netlist":{"path":netlist,"sha256":sha256(&netlist)?},"library":{"path":sclib,"sha256":sha256(&sclib)?},"flow_sha256":sha256(&generated_flow)?,"companion":{"path":sc,"sha256":sha256(&sc)?},"synthesis":synthesis,"reference_timing_path":{"availability":"unavailable","reason":"no source-bound reference path was supplied to this inspection run"},"stages":stages,"qualification":{"qualified":false,"reason":"native source-bound inspection and independent evidence review are required"}});
    write_json(&output.join("observations.json"), &observations)
}
fn write_json(path: &Path, value: &Value) -> Result<()> {
    std::fs::write(path, serde_json::to_vec_pretty(value)?)
        .with_context(|| format!("cannot write {}", path.display()))
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "requires explicit SC_UI_EXISTING_CAPTURE, SC_UI_EXISTING_WORK and SC_UI_EXISTING_CHECKPOINT"]
    fn retained_native_console_capture_matches_exact_source() {
        #[derive(serde::Deserialize)]
        struct Capture {
            source: Source,
        }
        #[derive(serde::Deserialize)]
        struct Source {
            source_checkpoint: std::path::PathBuf,
        }
        let input = |name| {
            std::path::PathBuf::from(
                std::env::var_os(name)
                    .expect("explicit retained capture/source/Work input required"),
            )
        };
        let path = input("SC_UI_EXISTING_CAPTURE");
        let work = input("SC_UI_EXISTING_WORK");
        let source: Capture = serde_json::from_reader(std::io::BufReader::new(
            std::fs::File::open(path.with_extension("json")).unwrap(),
        ))
        .unwrap();
        assert_eq!(
            source.source.source_checkpoint,
            input("SC_UI_EXISTING_CHECKPOINT")
        );
        super::verify_console_capture(&path, Some(&work)).unwrap();
    }
    use super::*;
    #[test]
    fn native_review_console_instance_set_rejects_duplicates_omissions_and_wrong_kind() {
        let instance = |raw| ObjectId {
            kind: ObjectKind::Instance,
            raw,
        };
        let expected = [instance(0), instance(1)];
        let captured = |objects: &[ObjectId]| {
            objects
                .iter()
                .map(|object| json!({"object":object,"bounds":[0,0,1,1]}))
                .collect::<Vec<_>>()
        };
        assert!(verify_instance_ids(expected.into_iter(), &captured(&expected)).is_ok());
        assert_eq!(
            verify_instance_ids(expected.into_iter(), &captured(&[instance(0), instance(0)]))
                .unwrap_err()
                .to_string(),
            "native capture repeats an instance identity"
        );
        assert_eq!(
            verify_instance_ids(expected.into_iter(), &captured(&[instance(0)]))
                .unwrap_err()
                .to_string(),
            "native captured instance identities differ from the source"
        );
        assert_eq!(
            verify_instance_ids(
                expected.into_iter(),
                &captured(&[
                    instance(0),
                    ObjectId {
                        kind: ObjectKind::Net,
                        raw: 1
                    }
                ])
            )
            .unwrap_err()
            .to_string(),
            "native geometry identity is not an Instance"
        );
        assert_eq!(
            verify_instance_ids(
                expected.into_iter(),
                &captured(&[instance(0), instance(1), instance(2)])
            )
            .unwrap_err()
            .to_string(),
            "native captured instance identities differ from the source"
        );
    }
    #[test]
    #[ignore = "requires SC_UI_REPLAY_CAPTURE, SC_UI_REPLAY_SEQUENCE, SC_UI_REPLAY_STATE and fresh SC_UI_REPLAY_OUTPUT"]
    fn native_live_retained_capture_replays_exact_step_resolution() {
        let capture =
            PathBuf::from(std::env::var_os("SC_UI_REPLAY_CAPTURE").expect("retained capture path"));
        let output = PathBuf::from(
            std::env::var_os("SC_UI_REPLAY_OUTPUT").expect("fresh replay evidence path"),
        );
        let sequence: u64 = std::env::var("SC_UI_REPLAY_SEQUENCE")
            .expect("expected command sequence")
            .parse()
            .unwrap();
        let state = std::env::var("SC_UI_REPLAY_STATE").expect("expected displayed state");
        assert!(!output.exists(), "replay must preserve existing evidence");
        let metadata: Value =
            serde_json::from_slice(&std::fs::read(capture.with_extension("json")).unwrap())
                .unwrap();
        let work = PathBuf::from(
            metadata["source"]["work"]
                .as_str()
                .expect("actual retained Work directory"),
        );
        verify_live_capture_at(&capture, &work, &output).unwrap();
        let evidence: Value = serde_json::from_slice(&std::fs::read(&output).unwrap()).unwrap();
        assert_eq!(evidence["command_sequence"], json!(sequence));
        assert_eq!(evidence["state"], json!(state));
        assert_eq!(
            evidence["checkpoint"]["path"],
            json!(work.join(format!("checkpoints/session_command.c{sequence}.sckpt")))
        );
        assert_eq!(evidence["instances_verified"], 20);
        assert_eq!(
            evidence["properties"],
            metadata["source"]["accepted_properties"]
        );
    }
    use sc_core::geom::{Orient, Point};
    use sc_db::{
        Db, MasterRef, PlaceStatus,
        checkpoint::{self, CheckpointHash, Reader},
    };
    use sc_view::{
        ObjectId, ObjectKind, SessionId,
        response::{Property, PropertyMaster, PropertyOrientation, PropertyStatus},
    };
    use serde_json::json;

    fn root() -> std::path::PathBuf {
        xtask::workspace_root()
    }
    fn key() -> ViewKey {
        ViewKey {
            session: SessionId([7; 16]),
            design: 9,
            generation: 2,
            epoch: 3,
            revision: 4,
        }
    }
    fn checkpoint() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("input.sckpt");
        let mut db = Db::new();
        let mut t = db.begin();
        let top = t.add_module("top");
        let master = t.add_module("leaf");
        let inst = t
            .add_inst("selected", top, MasterRef::Module(master))
            .unwrap();
        let net = t.add_net("connected", top).unwrap();
        for index in 0..257 {
            let pin = t.add_pin(inst, &format!("P{index}")).unwrap();
            t.connect(pin, Some(net)).unwrap();
        }
        t.place(
            inst,
            Point { x: 123, y: 456 },
            Orient::FS,
            PlaceStatus::Placed,
        )
        .unwrap();
        t.set_top(Some(top)).unwrap();
        let _ = t.commit("fixture");
        checkpoint::write(
            &db,
            CheckpointHash::root(b"fixture"),
            "fixture",
            sc_api::fact::FactSet::new(),
            &path,
        )
        .unwrap();
        (dir, path)
    }
    fn expected(path: &Path) -> PropertyPage {
        let scratch = tempfile::tempdir().unwrap();
        let reader = Reader::open_copy(path, scratch.path()).unwrap();
        let db = Db::from_checkpoint(&reader, &sc_app::sections::section_registry()).unwrap();
        let s = db.snapshot();
        let d = &s.design;
        let MasterRef::Module(master) = *d.insts.master.get(0) else {
            panic!("module master")
        };
        assert_eq!(*d.insts.orient.get(0), Orient::FS);
        PropertyPage {
            object: ObjectId {
                kind: ObjectKind::Instance,
                raw: 0,
            },
            geometry: sc_view::response::ObjectGeometry::Unavailable {
                reason: sc_view::response::GeometryUnavailable::AggregateUnavailable,
            },
            properties: vec![
                Property::Name(d.names.get(d.insts.name.get(0).raw()).to_string()),
                Property::Master(PropertyMaster::Module {
                    raw: master.raw(),
                    name: d
                        .names
                        .get(d.modules.name.get(master.raw()).raw())
                        .to_string(),
                }),
                Property::Location {
                    x: *d.insts.x.get(0),
                    y: *d.insts.y.get(0),
                },
                Property::Orientation(PropertyOrientation::Fs),
                Property::Status(PropertyStatus::Placed),
            ],
        }
    }
    #[test]
    fn view_flow_is_pinned_and_reaches_placement() {
        let root = root();
        let text = std::fs::read_to_string(root.join("bench/view.toml")).unwrap();
        let flow = std::fs::read_to_string(root.join("bench/flows/view-ibex.toml")).unwrap();
        validate_manifest(&root, &text, &flow).unwrap();
        let mut pins = crate::ref_designs::pinned_designs(&root).unwrap();
        let pin = pins.iter_mut().find(|d| d.name == "ibex-small").unwrap();
        assert_eq!(
            pin.source.commit,
            "a896ef22777a40ad3f5a2a3b97fecd5116480c4c"
        );
        let original = pin.source.commit.clone();
        pin.source.commit = "0".repeat(40);
        assert!(
            validate_pin(&root, pin)
                .unwrap_err()
                .to_string()
                .contains("source.commit")
        );
        pin.source.commit = original;
        pin.manifest.as_mut().unwrap().id = "wrong".into();
        assert!(
            validate_pin(&root, pin)
                .unwrap_err()
                .to_string()
                .contains("manifest.id")
        );
        for (from, to) in [
            ("bench/designs.toml", "bench/frontend/ibex.toml"),
            ("bench/reference/synth.toml", "wrong.toml"),
            ("nix/sky130.nix", "wrong.nix"),
        ] {
            let bad = text.replace(from, to);
            assert_ne!(bad, text);
            assert!(
                validate_manifest(&root, &bad, &flow).is_err(),
                "accepted {from} mutation"
            );
        }
        for omitted in ["floorplan", "detailed"] {
            let mut value: toml::Value = toml::from_str(&flow).unwrap();
            value["step"]
                .as_array_mut()
                .unwrap()
                .retain(|step| step["path"].as_str() != Some(omitted));
            let error =
                validate_manifest(&root, &text, &toml::to_string(&value).unwrap()).unwrap_err();
            assert!(error.to_string().contains("flow.steps"));
        }
        for (from, to) in [
            ("place.detailed", "place.check"),
            ("floorplan.init", "place.check"),
            ("utilisation = 0.5", "utilisation = 0.6"),
            ("init = \"center\"", "init = \"random\""),
        ] {
            let bad = flow.replace(from, to);
            assert_ne!(bad, flow);
            assert!(
                validate_manifest(&root, &text, &bad).is_err(),
                "accepted {from} mutation"
            );
        }
    }
    #[test]
    fn view_acceptance_rejects_wrong_identity() {
        let (_dir, path) = checkpoint();
        let expected = expected(&path);
        let (db, _) = load(&path).unwrap();
        assert_eq!(
            expected_instance(&db.snapshot().design, 0).unwrap().0,
            expected
        );
        compare(key(), &expected, key(), &expected).unwrap();
        for (index, replacement, field, want, got) in [
            (
                0,
                Property::Name("wrong".into()),
                "name",
                json!("selected"),
                json!("wrong"),
            ),
            (
                1,
                Property::Master(PropertyMaster::Module {
                    raw: 1,
                    name: "wrong".into(),
                }),
                "master",
                json!({"kind":"module","raw":1,"name":"leaf"}),
                json!({"kind":"module","raw":1,"name":"wrong"}),
            ),
            (
                2,
                Property::Location { x: 124, y: 456 },
                "location",
                json!({"x":123,"y":456}),
                json!({"x":124,"y":456}),
            ),
            (
                2,
                Property::Location { x: 123, y: 457 },
                "location",
                json!({"x":123,"y":456}),
                json!({"x":123,"y":457}),
            ),
            (
                3,
                Property::Orientation(PropertyOrientation::N),
                "orientation",
                json!("fs"),
                json!("n"),
            ),
        ] {
            let mut actual = expected.clone();
            actual.properties[index] = replacement;
            assert_eq!(
                compare(key(), &expected, key(), &actual).unwrap_err(),
                Mismatch {
                    field: field.into(),
                    expected: want,
                    actual: got
                }
            );
        }
        for field in ["session", "design", "generation", "epoch", "revision"] {
            let mut actual = key();
            match field {
                "session" => actual.session = SessionId([8; 16]),
                "design" => actual.design += 1,
                "generation" => actual.generation += 1,
                "epoch" => actual.epoch += 1,
                _ => actual.revision += 1,
            }
            assert_eq!(
                compare(key(), &expected, actual, &expected).unwrap_err(),
                Mismatch {
                    field: "key".into(),
                    expected: json!(key()),
                    actual: json!(actual)
                }
            );
        }
        let mut actual = expected.clone();
        actual.object.kind = ObjectKind::Net;
        assert_eq!(
            compare(key(), &expected, key(), &actual).unwrap_err().field,
            "object"
        );
    }
    #[test]
    fn output_guard_preserves_existing_contents() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("evidence");
        create_output(&output).unwrap();
        std::fs::create_dir_all(&output).unwrap();
        std::fs::write(output.join("keep"), b"sole evidence").unwrap();
        assert!(
            create_output(&output)
                .unwrap_err()
                .to_string()
                .contains("already exists")
        );
        assert_eq!(
            std::fs::read(output.join("keep")).unwrap(),
            b"sole evidence"
        );
    }
    #[test]
    fn view_alias_resolution_preserves_exact_diagnostics() {
        let (_input, path) = checkpoint();
        let dir = tempfile::tempdir().unwrap();
        let checkpoints = dir.path().join("checkpoints");
        std::fs::create_dir(&checkpoints).unwrap();
        let full = checkpoints.join("detailed.sckpt");
        std::fs::copy(path, &full).unwrap();
        let hash = CheckpointHash::root(b"fixture");
        let alias = checkpoints.join("check.alias");
        std::fs::write(
            &alias,
            format!("hash {hash}\nsource detailed\nsource_hash {hash}\n"),
        )
        .unwrap();
        let check = StepPath::parse("check").unwrap();
        assert_eq!(
            sc_app::store::resolve_step(dir.path(), &check).unwrap(),
            full
        );
        std::fs::write(
            &alias,
            format!(
                "hash {hash}\nsource detailed\nsource_hash {}\n",
                CheckpointHash::root(b"wrong")
            ),
        )
        .unwrap();
        let error = sc_app::store::resolve_step(dir.path(), &check).unwrap_err();
        assert_eq!(error.code().as_str(), "APP0602");
        assert!(error.message.contains("check"));
        assert!(error.message.contains(&hash.to_string()));
        assert!(
            error
                .message
                .contains(&CheckpointHash::root(b"wrong").to_string())
        );
        std::fs::write(&alias, "broken\n").unwrap();
        let error = sc_app::store::resolve_step(dir.path(), &check).unwrap_err();
        assert_eq!(error.code().as_str(), "APP0604");
        assert!(error.message.contains("damaged"));
    }
    #[test]
    #[ignore = "requires an explicit current companion in SC_VIEW_TEST_SC"]
    fn real_local_client_reads_all_pages_and_joins_owned_workers() {
        let (_dir, path) = checkpoint();
        let sc = std::env::var_os("SC_VIEW_TEST_SC")
            .expect("set SC_VIEW_TEST_SC to the current companion path");
        let observed = inspect_checkpoint(&path, Path::new(&sc)).unwrap();
        assert_eq!(observed["checkpoint"]["top"], "top");
        assert_eq!(observed["selected"][0]["actual"], json!(expected(&path)));
        assert_eq!(observed["net"]["endpoints"].as_array().unwrap().len(), 257);
        assert_eq!(observed["net"]["pages"].as_array().unwrap().len(), 2);
        assert_eq!(
            observed["cleanup"],
            json!({"proxy_reaped":true,"server_joined":true})
        );
        assert_eq!(observed["stale_session_rejected"], true);
        assert_eq!(observed["timing_availability"]["key"], observed["key"]);
        assert_eq!(
            observed["timing_availability"]["data"]["reasons"],
            json!([
                "missing_constraints",
                "missing_library",
                "missing_configuration"
            ])
        );
        let native = native_expectations(&observed);
        assert_eq!(
            native["net"]["endpoints"].as_array().unwrap().len(),
            256,
            "native expectation payload must retain one bounded page"
        );
        assert_eq!(native["net"]["total_endpoints"], 257);
    }
    #[test]
    #[ignore = "requires an explicit current companion in SC_VIEW_TEST_SC"]
    fn real_local_client_cleanup_covers_mismatch_and_unwind() {
        let (_dir, path) = checkpoint();
        let sc = std::env::var_os("SC_VIEW_TEST_SC").expect("explicit companion");
        let private = tempfile::Builder::new()
            .prefix("scv-f-")
            .tempdir_in("/tmp")
            .unwrap();
        let exercise = |unwind: bool| {
            let (config, _) = ServeConfig::resolve(LimitConfig::default(), None, None).unwrap();
            let mut owned =
                Inspection::start(&path, Path::new(&sc), private.path(), config).unwrap();
            assert!(owned.proxy.is_some());
            assert!(matches!(
                wait(&mut owned.client, RequestId(1)).unwrap(),
                ViewReply::Hello(_)
            ));
            assert!(private.path().join("session.json").exists());
            assert!(!unwind, "intentional inspection unwind");
            let expected = expected(&path);
            let mut actual = expected.clone();
            actual.properties[0] = Property::Name("wrong".into());
            compare(key(), &expected, key(), &actual)
        };
        let error = exercise(false).unwrap_err();
        assert_eq!(error.field, "name");
        assert!(!private.path().join("session.json").exists());
        assert!(!private.path().join("session.sock").exists());
        assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| exercise(true))).is_err());
        assert!(!private.path().join("session.json").exists());
        assert!(!private.path().join("session.sock").exists());
    }
    #[test]
    fn checkpoint_failure_retains_diagnostic_and_owned_output() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bad.sckpt");
        std::fs::write(&path, b"invalid checkpoint").unwrap();
        let output = dir.path().join("evidence");
        let options = Options {
            design: None,
            checkpoint: Some(path.clone()),
            output: output.clone(),
            sc: Some(std::env::current_exe().unwrap()),
        };
        let error = run(&root(), &options).unwrap_err();
        assert!(error.to_string().contains("DB0102"));
        assert!(error.to_string().contains("bad.sckpt"));
        let failure: Value =
            serde_json::from_slice(&std::fs::read(output.join("failure.json")).unwrap()).unwrap();
        assert_eq!(failure["diagnostic"]["code"], "DB0102");
        assert!(
            failure["diagnostic"]["message"]
                .as_str()
                .unwrap()
                .contains("bad.sckpt")
        );
        assert_eq!(failure["qualified"], false);
        assert_eq!(std::fs::read(path).unwrap(), b"invalid checkpoint");
    }
}
