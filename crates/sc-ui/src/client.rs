//! The JSON client of `siliconcraft serve`: status, inspection and control. Blocking; it runs on worker
//! threads, never on the UI thread.

use std::path::Path;
use std::sync::Arc;

use sc_tiles::http::{Conn, Target};

use sc_tiles::route::{ClientMeta, parse_meta};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::tiles::valid_cid;
use crate::webfiles::{Recorder, answer_file};
use crate::webnet::{Lookup, Store};

/// The error code of a request that a snapshot holds no answer to.
const NOT_IN_SNAPSHOT: &str = "not_in_snapshot";

/// Why a call failed.
#[derive(Clone, Debug, PartialEq)]
pub enum Fail {
    /// The server cannot be reached or hung up.
    Disconnected(String),
    /// The server answered with an error.
    Http {
        /// The status code.
        status: u16,
        /// The `error.code` of the body.
        code: String,
        /// The `error.message` of the body.
        message: String,
    },
    /// The answer is not what this client expects.
    Format(String),
    /// The file of a static snapshot is on its way (the browser build only). The driver that
    /// runs the call keeps it queued and runs it again; this never reaches a panel.
    Pending,
}

impl std::fmt::Display for Fail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Fail::Disconnected(m) => write!(f, "disconnected: {m}"),
            // Not an error of a server: the message says it all.
            Fail::Http { code, message, .. } if code == NOT_IN_SNAPSHOT => write!(f, "{message}"),
            Fail::Http {
                status,
                code,
                message,
            } => write!(f, "{status} {code}: {message}"),
            Fail::Format(m) => write!(f, "unexpected answer: {m}"),
            Fail::Pending => write!(f, "waiting for the snapshot"),
        }
    }
}

impl std::error::Error for Fail {}

/// The state of the server (`GET /v1/status`).
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Status {
    /// `live` or `read_only`.
    pub mode: String,
    /// The server process: random at its start. A new one restarts the epochs and the keys.
    #[serde(default)]
    pub instance: String,
    /// Views published so far.
    pub epoch: u64,
    /// The content id of the current view.
    pub content_id: String,
    /// The tiles that differ from the view before; `None` for "all".
    #[serde(default)]
    pub changed_tiles: Option<Vec<[u32; 3]>>,
    /// The view before.
    #[serde(default)]
    pub previous_content_id: Option<String>,
    /// `idle`, `command`, `undo` or `redo`.
    #[serde(default)]
    pub activity: String,
    /// True while a pyramid is being built.
    #[serde(default)]
    pub building: bool,
    /// The readiness of the session for a command.
    #[serde(default)]
    pub readiness: Option<String>,
    /// The state a command is issued against.
    #[serde(default)]
    pub key: Option<Value>,
    /// The state undo and redo are issued against.
    #[serde(default)]
    pub command_state: Option<Value>,
    /// The last failed rebuild.
    #[serde(default)]
    pub build_error: Option<Value>,
    /// Set when the session stopped.
    #[serde(default)]
    pub failed: Option<String>,
}

/// A row of a hierarchy or search page.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Entry {
    /// `module`, `instance`, `net`, `pin` or `port`.
    pub kind: String,
    /// The row.
    pub id: u32,
    /// The name.
    pub name: String,
    /// The module that holds it.
    #[serde(default)]
    pub module: Option<String>,
    /// True when there is something below it.
    #[serde(default)]
    pub has_children: bool,
    /// The score of a fuzzy match.
    #[serde(default)]
    pub score: Option<u32>,
    /// The indices of the characters of `name` that matched, for the highlight.
    #[serde(default)]
    pub positions: Vec<u32>,
}

/// One end of a net.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Endpoint {
    /// `pin` or `port`.
    pub kind: String,
    /// The row.
    pub id: u32,
    /// The pin or port name.
    pub name: String,
    /// The owner (instance or module).
    pub owner: Owner,
    /// The box of the instance of a pin.
    #[serde(default)]
    pub rect: Option<[i32; 4]>,
}

/// The owner of an endpoint.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Owner {
    /// `instance` or `module`.
    pub kind: String,
    /// The row.
    pub id: u32,
    /// The name.
    pub name: String,
}

/// A pin or port with its place, from the points and connections routes.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct PointRow {
    /// The pin or port.
    pub pin: PinRef,
    /// The owner (instance or module).
    pub owner: Owner,
    /// The place in DBU, when it has one.
    #[serde(default)]
    pub x: Option<i32>,
    /// The place in DBU, when it has one.
    #[serde(default)]
    pub y: Option<i32>,
    /// `driver`, `load` or `bidir`.
    pub dir: String,
    /// The box of the instance of a pin.
    #[serde(default)]
    pub rect: Option<[i32; 4]>,
}

/// The name of a pin or port in a [`PointRow`].
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct PinRef {
    /// `pin` or `port`.
    #[serde(default)]
    pub kind: String,
    /// The row.
    pub id: u32,
    /// The pin or port name.
    pub name: String,
}

/// A net of a [`ConnRow`].
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct NetRef {
    /// The row.
    pub id: u32,
    /// The name.
    pub name: String,
}

/// One pin of an instance and the other ends of its net.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct ConnRow {
    /// The pin of the instance.
    pub pin: PointRow,
    /// Its net, when connected.
    #[serde(default)]
    pub net: Option<NetRef>,
    /// The other ends, nearest first.
    #[serde(default)]
    pub others: Vec<PointRow>,
    /// How many other ends the net has.
    #[serde(default)]
    pub others_total: u64,
    /// True when `others` is shorter than `others_total`.
    #[serde(default)]
    pub cut: bool,
    /// The box of every placed end of the net.
    #[serde(default)]
    pub bbox: Option<[i32; 4]>,
}

/// One rectangle of the wiring of a net.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct ShapeRow {
    /// The technology layer index.
    pub layer: u16,
    /// The layer name.
    pub layer_name: String,
    /// `wire`, `via_cut`, `via_below`, `via_above` or the kind name of special wiring.
    pub kind: String,
    /// True for special wiring.
    #[serde(default)]
    pub special: bool,
    /// `[x0, y0, x1, y1]` in DBU.
    pub rect: [i32; 4],
}

/// The reply of the shapes route.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct ShapesReply {
    /// The rectangles.
    pub items: Vec<ShapeRow>,
    /// True when more rectangles matched than were sent.
    #[serde(default)]
    pub cut: bool,
}

/// A page and the cursor of the next one.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Page<T> {
    /// The rows.
    pub items: Vec<T>,
    /// The cursor of the next page, if there is one.
    pub next: Option<u64>,
}

/// The answer of `design.object`: the properties and the parts that were asked for.
#[derive(Clone, Debug, Deserialize)]
struct Object {
    #[serde(default)]
    pins: Option<Page<PointRow>>,
    #[serde(default)]
    shapes: Option<ShapesReply>,
    #[serde(default)]
    connections: Option<Page<ConnRow>>,
}

/// A page of a search: the cursor is the reference of the last row.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct SearchPage {
    /// The rows.
    pub items: Vec<Entry>,
    /// The answer was cut by the work budget: a better match may be missing.
    #[serde(default)]
    pub cut: bool,
}

/// What is known about an object.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Props {
    /// The kind.
    pub kind: String,
    /// The row.
    pub id: u32,
    /// The name.
    pub name: String,
    /// The box of a placed instance.
    #[serde(default)]
    pub rect: Option<[i32; 4]>,
    /// Named values.
    pub fields: Vec<Field>,
}

/// One named value.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Field {
    /// The name.
    pub name: String,
    /// The value.
    pub value: String,
}

/// An accepted command of the history.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Record {
    /// Its number.
    pub sequence: u64,
    /// The command id.
    #[serde(default)]
    pub command: Option<String>,
    /// `applied`, `undone` or `abandoned`.
    pub disposition: String,
    /// `undoable`, `query` or `barrier`.
    pub action: String,
}

/// The history of the session.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct History {
    /// The most commands it keeps.
    pub max_accepted_commands: u64,
    /// The commands.
    pub records: Vec<Record>,
}

/// An event of the observation ring.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Observation {
    /// Its number.
    pub seq: u64,
    /// What happened.
    pub event: Value,
}

/// A page of observations.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Observations {
    /// The events.
    pub items: Vec<Observation>,
    /// The number to ask for next.
    pub next: u64,
    /// True when events after the cursor were dropped.
    #[serde(default)]
    pub gap: bool,
}

/// Where the calls of an [`Api`] go.
#[derive(Clone, Debug)]
enum Backend {
    /// A server over HTTP.
    Http(Target),
    /// The files of a static snapshot, fetched by the browser.
    Static(Arc<Store>),
    /// Another client, with its answers kept for a snapshot (the export).
    Record(Box<Api>, Arc<Recorder>),
}

/// A client of one server.
#[derive(Clone, Debug)]
pub struct Api {
    backend: Backend,
}

/// The error of an answer that is not a 200.
pub(crate) fn http_fail(status: u16, body: &[u8]) -> Fail {
    let v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    Fail::Http {
        status,
        code: v["error"]["code"].as_str().unwrap_or("").to_owned(),
        message: v["error"]["message"]
            .as_str()
            .unwrap_or(&String::from_utf8_lossy(body))
            .to_owned(),
    }
}

/// The answer of a snapshot to a request: the file of the request, or 404 when the snapshot has
/// none.
fn snapshot_call(
    store: &Store,
    method: &str,
    path: &str,
    body: Option<&Value>,
) -> Result<(u16, Vec<u8>), Fail> {
    let not_served = || {
        let reply =
            json!({"error": {"code": NOT_IN_SNAPSHOT, "message": "not served in this snapshot"}});
        Ok((404, reply.to_string().into_bytes()))
    };
    let Some(name) = answer_file(method, path, body) else {
        return not_served();
    };
    let Some(status) = store.index().answer(&name) else {
        return not_served();
    };
    match store.read(&name) {
        Lookup::Bytes(b) => Ok((status, b.to_vec())),
        Lookup::Pending => Err(Fail::Pending),
        Lookup::Failed(e) => Err(Fail::Disconnected(e)),
    }
}

impl Api {
    /// A client of the server on `target`.
    #[must_use]
    pub fn new(target: Target) -> Api {
        Api {
            backend: Backend::Http(target),
        }
    }

    /// A client of the snapshot in `store`.
    #[must_use]
    pub fn snapshot(store: Arc<Store>) -> Api {
        Api {
            backend: Backend::Static(store),
        }
    }

    /// This client, with every answer to a request of the JSON routes kept in `rec`.
    #[must_use]
    pub fn recording(self, rec: Arc<Recorder>) -> Api {
        Api {
            backend: Backend::Record(Box::new(self), rec),
        }
    }

    /// The store of the snapshot this client reads, if it reads one.
    #[must_use]
    pub fn store(&self) -> Option<&Arc<Store>> {
        match &self.backend {
            Backend::Static(s) => Some(s),
            _ => None,
        }
    }

    /// A client of the server on the Unix socket `path`.
    #[must_use]
    pub fn unix(path: &Path) -> Api {
        Api::new(Target::Unix(path.to_owned()))
    }

    /// Where the server is; `None` for a snapshot.
    #[must_use]
    pub fn target(&self) -> Option<&Target> {
        match &self.backend {
            Backend::Http(t) => Some(t),
            Backend::Static(_) => None,
            Backend::Record(inner, _) => inner.target(),
        }
    }

    /// One call; the status and the body whatever the status.
    pub(crate) fn call_raw(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<(u16, Vec<u8>), Fail> {
        let target = match &self.backend {
            Backend::Http(t) => t,
            Backend::Static(store) => return snapshot_call(store, method, path, body),
            Backend::Record(inner, rec) => {
                let (status, bytes) = inner.call_raw(method, path, body)?;
                rec.note(method, path, body, status, &bytes);
                return Ok((status, bytes));
            }
        };
        let mut conn = Conn::connect(target).map_err(|e| Fail::Disconnected(e.to_string()))?;
        let reply = match body {
            None => conn.get(path),
            Some(b) => conn.post(path, b.to_string().as_bytes()),
        }
        .map_err(|e| Fail::Disconnected(format!("{method} {path}: {e}")))?;
        Ok((reply.status, reply.body))
    }

    fn call(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Vec<u8>, Fail> {
        let (status, body) = self.call_raw(method, path, body)?;
        if status == 200 {
            return Ok(body);
        }
        Err(http_fail(status, &body))
    }

    pub(crate) fn json<T: for<'de> Deserialize<'de>>(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<T, Fail> {
        let bytes = self.call(method, path, body)?;
        serde_json::from_slice(&bytes).map_err(|e| Fail::Format(format!("{path}: {e}")))
    }

    /// `GET /v1/meta`.
    ///
    /// # Errors
    /// [`Fail`].
    pub fn meta(&self) -> Result<ClientMeta, Fail> {
        let bytes = self.call("GET", "/v1/meta", None)?;
        std::str::from_utf8(&bytes)
            .ok()
            .and_then(parse_meta)
            .filter(|m| valid_cid(&m.cid))
            .ok_or_else(|| Fail::Format("/v1/meta".into()))
    }

    /// `GET /v1/status`, waiting for a view after `after_epoch` when given.
    ///
    /// # Errors
    /// [`Fail`].
    pub fn status(&self, after_epoch: Option<u64>) -> Result<Status, Fail> {
        let path = match after_epoch {
            Some(e) => format!("/v1/status?after_epoch={e}"),
            None => "/v1/status".to_owned(),
        };
        let st: Status = self.json("GET", &path, None)?;
        let bad = !valid_cid(&st.content_id)
            || st
                .previous_content_id
                .as_deref()
                .is_some_and(|p| !valid_cid(p));
        if bad {
            return Err(Fail::Format("/v1/status: not a content id".into()));
        }
        Ok(st)
    }

    /// `POST /v1/{cid}/cmd/{name}`: the servable command `name` with `params`; its output.
    fn cmd<T: for<'de> Deserialize<'de>>(
        &self,
        cid: &str,
        name: &str,
        params: &Value,
    ) -> Result<T, Fail> {
        self.json("POST", &format!("/v1/{cid}/cmd/{name}"), Some(params))
    }

    /// `design.object` of `kind` and `id`: the properties.
    ///
    /// # Errors
    /// [`Fail`].
    pub fn properties(&self, cid: &str, kind: &str, id: u32) -> Result<Props, Fail> {
        self.cmd(cid, "design.object", &json!({"kind": kind, "id": id}))
    }

    /// `design.find`: the instances and nets that fuzzy-match the text `q` (the best matches, with
    /// the positions of the matched characters), or with `exact` the net named `q`.
    ///
    /// # Errors
    /// [`Fail`].
    pub fn search(&self, cid: &str, q: &str, exact: bool, limit: u32) -> Result<SearchPage, Fail> {
        let params = if exact {
            json!({"kind": ["net"], "name": q, "match": "exact", "limit": limit})
        } else {
            json!({"kind": ["instance", "net"], "name": q, "match": "fuzzy", "limit": limit})
        };
        self.cmd(cid, "design.find", &params)
    }

    /// `design.object` of a net with `pins`: its pins and ports.
    ///
    /// # Errors
    /// [`Fail`].
    pub fn net(&self, cid: &str, id: u32, after: u64, limit: u32) -> Result<Page<Endpoint>, Fail> {
        let p = self.net_pins(cid, id, after, limit)?;
        Ok(Page {
            items: p
                .items
                .into_iter()
                .map(|r| Endpoint {
                    kind: r.pin.kind,
                    id: r.pin.id,
                    name: r.pin.name,
                    owner: r.owner,
                    rect: r.rect,
                })
                .collect(),
            next: p.next,
        })
    }

    /// `design.object` of a net with `pins`: its pins and ports with their places.
    ///
    /// # Errors
    /// [`Fail`].
    pub fn net_points(
        &self,
        cid: &str,
        id: u32,
        after: u64,
        limit: u32,
    ) -> Result<Page<PointRow>, Fail> {
        self.net_pins(cid, id, after, limit)
    }

    fn net_pins(&self, cid: &str, id: u32, after: u64, limit: u32) -> Result<Page<PointRow>, Fail> {
        let o: Object = self.cmd(
            cid,
            "design.object",
            &json!({"kind": "net", "id": id, "include": "pins", "after": after, "limit": limit}),
        )?;
        Ok(o.pins.unwrap_or(Page {
            items: Vec::new(),
            next: None,
        }))
    }

    /// `design.object` of a net with `shapes`, only what touches `bbox` when given.
    ///
    /// # Errors
    /// [`Fail`].
    pub fn net_shapes(
        &self,
        cid: &str,
        id: u32,
        bbox: Option<[i32; 4]>,
        limit: u32,
    ) -> Result<ShapesReply, Fail> {
        let mut p = json!({"kind": "net", "id": id, "include": "shapes", "limit": limit});
        if let Some(b) = bbox {
            p["within"] = json!(b);
        }
        let o: Object = self.cmd(cid, "design.object", &p)?;
        Ok(o.shapes.unwrap_or(ShapesReply {
            items: Vec::new(),
            cut: false,
        }))
    }

    /// `design.object` of an instance with `connections`.
    ///
    /// # Errors
    /// [`Fail`].
    pub fn connections(
        &self,
        cid: &str,
        id: u32,
        after: u64,
        limit: u32,
        nearest: u32,
    ) -> Result<Page<ConnRow>, Fail> {
        let o: Object = self.cmd(
            cid,
            "design.object",
            &json!({
                "kind": "instance", "id": id, "include": "connections",
                "after": after, "limit": limit, "nearest": nearest,
            }),
        )?;
        Ok(o.connections.unwrap_or(Page {
            items: Vec::new(),
            next: None,
        }))
    }

    /// `GET /v1/history`.
    ///
    /// # Errors
    /// [`Fail`].
    pub fn history(&self) -> Result<History, Fail> {
        self.json("GET", "/v1/history", None)
    }

    /// `GET /v1/observations`.
    ///
    /// # Errors
    /// [`Fail`].
    pub fn observations(&self, after: u64, limit: u32) -> Result<Observations, Fail> {
        self.json(
            "GET",
            &format!("/v1/observations?after={after}&limit={limit}"),
            None,
        )
    }

    /// `POST /v1/command`.
    ///
    /// # Errors
    /// [`Fail`].
    pub fn command(&self, command: &str, params: &Value, expected: &Value) -> Result<Value, Fail> {
        let body = json!({"command": command, "params": params, "expected": expected});
        self.json("POST", "/v1/command", Some(&body))
    }

    /// `POST /v1/undo` or `/v1/redo`.
    ///
    /// # Errors
    /// [`Fail`].
    pub fn action(&self, redo: bool, expected: &Value) -> Result<Value, Fail> {
        let path = if redo { "/v1/redo" } else { "/v1/undo" };
        self.json("POST", path, Some(&json!({"expected": expected})))
    }

    /// `POST /v1/cancel`.
    ///
    /// # Errors
    /// [`Fail`].
    pub fn cancel(&self) -> Result<Value, Fail> {
        self.json("POST", "/v1/cancel", Some(&json!({})))
    }
}
