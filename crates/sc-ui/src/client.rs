//! The JSON client of `sc serve`: status, inspection and control. Blocking; it runs on worker
//! threads, never on the UI thread.

use std::fmt::Write as _;
use std::path::Path;

use sc_tiles::http::{Conn, Target};

use sc_tiles::route::{ClientMeta, parse_meta};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::tiles::valid_cid;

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
}

impl std::fmt::Display for Fail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Fail::Disconnected(m) => write!(f, "disconnected: {m}"),
            Fail::Http {
                status,
                code,
                message,
            } => write!(f, "{status} {code}: {message}"),
            Fail::Format(m) => write!(f, "unexpected answer: {m}"),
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
}

/// The name of a pin or port in a [`PointRow`].
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct PinRef {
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

/// A client of one server.
#[derive(Clone, Debug)]
pub struct Api {
    target: Target,
}

pub(crate) fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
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

impl Api {
    /// A client of the server on `target`.
    #[must_use]
    pub fn new(target: Target) -> Api {
        Api { target }
    }

    /// A client of the server on the Unix socket `path`.
    #[must_use]
    pub fn unix(path: &Path) -> Api {
        Api::new(Target::Unix(path.to_owned()))
    }

    /// Where the server is.
    #[must_use]
    pub fn target(&self) -> &Target {
        &self.target
    }

    /// One call; the status and the body whatever the status.
    pub(crate) fn call_raw(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<(u16, Vec<u8>), Fail> {
        let mut conn =
            Conn::connect(&self.target).map_err(|e| Fail::Disconnected(e.to_string()))?;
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

    /// `GET /v1/{cid}/object/{kind}/{id}`.
    ///
    /// # Errors
    /// [`Fail`].
    pub fn properties(&self, cid: &str, kind: &str, id: u32) -> Result<Props, Fail> {
        self.json("GET", &format!("/v1/{cid}/object/{kind}/{id}"), None)
    }

    /// `GET /v1/{cid}/search`.
    ///
    /// # Errors
    /// [`Fail`].
    pub fn search(&self, cid: &str, q: &str, after: u64, limit: u32) -> Result<Page<Entry>, Fail> {
        self.json(
            "GET",
            &format!(
                "/v1/{cid}/search?q={}&after={after}&limit={limit}",
                encode(q)
            ),
            None,
        )
    }

    /// `GET /v1/{cid}/hierarchy`.
    ///
    /// # Errors
    /// [`Fail`].
    pub fn hierarchy(
        &self,
        cid: &str,
        parent: Option<(&str, u32)>,
        after: u64,
        limit: u32,
    ) -> Result<Page<Entry>, Fail> {
        let parent = parent.map_or(String::new(), |(k, id)| format!("&parent={k}:{id}"));
        self.json(
            "GET",
            &format!("/v1/{cid}/hierarchy?after={after}&limit={limit}{parent}"),
            None,
        )
    }

    /// `GET /v1/{cid}/net/{id}`.
    ///
    /// # Errors
    /// [`Fail`].
    pub fn net(&self, cid: &str, id: u32, after: u64, limit: u32) -> Result<Page<Endpoint>, Fail> {
        self.json(
            "GET",
            &format!("/v1/{cid}/net/{id}?after={after}&limit={limit}"),
            None,
        )
    }

    /// `GET /v1/{cid}/net/{id}/points`.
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
        self.json(
            "GET",
            &format!("/v1/{cid}/net/{id}/points?after={after}&limit={limit}"),
            None,
        )
    }

    /// `GET /v1/{cid}/net/{id}/shapes`, bounded to `bbox` when given.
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
        let window = bbox.map_or_else(String::new, |b| {
            format!("bbox={},{},{},{}&", b[0], b[1], b[2], b[3])
        });
        self.json(
            "GET",
            &format!("/v1/{cid}/net/{id}/shapes?{window}limit={limit}"),
            None,
        )
    }

    /// `GET /v1/{cid}/object/instance/{id}/connections`.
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
        self.json(
            "GET",
            &format!(
                "/v1/{cid}/object/instance/{id}/connections?after={after}&limit={limit}&nearest={nearest}"
            ),
            None,
        )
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
