//! The routes: tiles and metadata from `sc-tiles`, inspection queries from `sc-app`.

use std::sync::Arc;

use http_body_util::{BodyExt, Full, Limited};
use hyper::body::{Bytes, Incoming};
use hyper::header::{ALLOW, CACHE_CONTROL, CONTENT_TYPE, HeaderValue, IF_NONE_MATCH};
use hyper::{Method, Request, Response, StatusCode};
use sc_app::inspect::{self, Connection, Endpoint, Entry, Kind, Page, PinPoint, Properties};
use sc_app::served_timing::{Check, PathQuery, QueryError, TimerModel};

use serde_json::{Value, json};

use crate::hub::View;
use crate::query::Query;
use crate::{Config, State};

/// A failed request: a status and a message.
#[derive(Debug)]
pub(crate) struct ApiError {
    status: StatusCode,
    code: &'static str,
    message: String,
    /// A diagnostic that explains a refused command.
    pub(crate) extra: Option<Value>,
}

impl ApiError {
    pub(crate) fn new(status: StatusCode, code: &'static str, message: &str) -> Self {
        Self {
            status,
            code,
            message: message.to_owned(),
            extra: None,
        }
    }

    pub(crate) fn bad(message: &str) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code: "bad_request",
            message: message.to_owned(),
            extra: None,
        }
    }

    fn not_found(message: &str) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            code: "not_found",
            message: message.to_owned(),
            extra: None,
        }
    }

    fn internal(message: &str) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            code: "internal",
            message: message.to_owned(),
            extra: None,
        }
    }
}

impl From<inspect::Error> for ApiError {
    fn from(e: inspect::Error) -> Self {
        match e.kind {
            inspect::ErrorKind::InvalidParams => Self {
                status: StatusCode::BAD_REQUEST,
                code: "invalid_params",
                message: e.message,
                extra: None,
            },
            inspect::ErrorKind::NotFound => Self {
                status: StatusCode::NOT_FOUND,
                code: "not_found",
                message: e.message,
                extra: None,
            },
        }
    }
}

fn json_reply(status: StatusCode, body: &Value, immutable: bool) -> Response<Full<Bytes>> {
    json_text_reply(status, body.to_string(), immutable)
}

fn json_text_reply(status: StatusCode, text: String, immutable: bool) -> Response<Full<Bytes>> {
    let mut r = Response::new(Full::new(Bytes::from(text)));
    *r.status_mut() = status;
    let h = r.headers_mut();
    h.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    h.insert(
        CACHE_CONTROL,
        HeaderValue::from_static(if immutable {
            "public, max-age=31536000, immutable"
        } else {
            "no-store"
        }),
    );
    r
}

fn error_reply(e: &ApiError) -> Response<Full<Bytes>> {
    let mut body = json!({"error": {"code": e.code, "message": e.message}});
    if let Some(extra) = &e.extra {
        body["error"]["diagnostic"] = extra.clone();
    }
    json_reply(e.status, &body, false)
}

fn entry_json(e: &Entry) -> Value {
    json!({
        "kind": e.kind.name(),
        "id": e.id,
        "name": e.name,
        "module": e.module,
        "has_children": e.has_children,
    })
}

fn endpoint_json(e: &Endpoint) -> Value {
    json!({
        "kind": e.kind.name(),
        "id": e.id,
        "name": e.name,
        "bit": e.bit,
        "owner": {"kind": e.owner_kind.name(), "id": e.owner_id, "name": e.owner_name},
        "rect": e.rect,
    })
}

fn pin_point_json(p: &PinPoint) -> Value {
    let e = &p.endpoint;
    json!({
        "pin": {"kind": e.kind.name(), "id": e.id, "name": e.name, "bit": e.bit},
        "owner": {"kind": e.owner_kind.name(), "id": e.owner_id, "name": e.owner_name},
        "x": p.point.map(|q| q[0]),
        "y": p.point.map(|q| q[1]),
        "no_point": p.no_point,
        "dir": p.dir.name(),
    })
}

fn connection_json(c: &Connection) -> Value {
    json!({
        "pin": pin_point_json(&c.pin),
        "net": c.net.as_ref().map(|(id, name)| json!({"id": id, "name": name})),
        "others": c.others.iter().map(pin_point_json).collect::<Vec<_>>(),
        "others_total": c.others_total,
        "cut": c.cut,
        "bbox": c.bbox,
    })
}

/// `x0,y0,x1,y1` of a `bbox` parameter.
fn bbox(text: &str) -> Result<[i32; 4], ApiError> {
    let numbers: Result<Vec<i32>, _> = text.split(',').map(str::parse::<i32>).collect();
    match numbers.as_deref() {
        Ok(&[x0, y0, x1, y1]) => Ok([x0, y0, x1, y1]),
        Ok(_) => Err(ApiError::bad("`bbox` is `x0,y0,x1,y1`")),
        Err(_) => Err(ApiError::bad(
            "`bbox` has a value that is not a number in range",
        )),
    }
}

fn id_of(s: &str) -> Result<u32, ApiError> {
    s.parse()
        .map_err(|_| ApiError::bad("the id is not a number in range"))
}

fn properties_json(p: &Properties) -> Value {
    json!({
        "kind": p.kind.name(),
        "id": p.id,
        "name": p.name,
        "rect": p.rect,
        "fields": p.fields.iter().map(|(k, v)| json!({"name": k, "value": v})).collect::<Vec<_>>(),
    })
}

fn page_json<T>(p: &Page<T>, item: impl Fn(&T) -> Value) -> Value {
    json!({"items": p.items.iter().map(item).collect::<Vec<_>>(), "next": p.next})
}

/// `kind:id` of a `parent` parameter.
fn parent(s: &str) -> Result<(Kind, u32), ApiError> {
    let (k, id) = s
        .split_once(':')
        .ok_or_else(|| ApiError::bad("`parent` is `kind:id`"))?;
    let kind = Kind::parse(k).ok_or_else(|| ApiError::bad("`parent` names an unknown kind"))?;
    let id = id
        .parse()
        .map_err(|_| ApiError::bad("`parent` has an id that is not a number in range"))?;
    Ok((kind, id))
}

/// Other pins listed per net of an instance when a request gives no `nearest`.
const DEFAULT_NEAREST: usize = 32;

/// One inspection request, run on the blocking pool.
fn inspect_reply(
    view: &View,
    config: &Config,
    rest: &[String],
    query: &Query,
) -> Result<Value, ApiError> {
    let design = &view.snapshot.design;
    let limits = &config.limits;
    // Built by the first request that starts from a net; the others wait for that build.
    let index = || view.net_index.get(design);
    let page = query.number("limit", config.default_page)?;
    let after: u64 = query.number("after", 0)?;
    match rest {
        [object, kind, id] if object == "object" => {
            query.only(&[])?;
            let kind = Kind::parse(kind).ok_or_else(|| ApiError::not_found("unknown kind"))?;
            let id: u32 = id
                .parse()
                .map_err(|_| ApiError::bad("the id is not a number in range"))?;
            Ok(properties_json(&inspect::properties(
                design, kind, id, limits,
            )?))
        }
        [search] if search == "search" => {
            query.only(&["q", "after", "limit"])?;
            let needle = query
                .get("q")
                .ok_or_else(|| ApiError::bad("`q` is required"))?;
            let p = inspect::search(design, needle, after, page, limits)?;
            Ok(page_json(&p, entry_json))
        }
        [hierarchy] if hierarchy == "hierarchy" => {
            query.only(&["parent", "after", "limit"])?;
            let parent = query.get("parent").map(parent).transpose()?;
            let p = inspect::hierarchy(design, parent, after, page, limits)?;
            Ok(page_json(&p, entry_json))
        }
        [net, id, points] if net == "net" && points == "points" => {
            query.only(&["after", "limit"])?;
            let p = inspect::net_points(design, index(), id_of(id)?, after, page, limits)?;
            Ok(page_json(&p, pin_point_json))
        }
        [net, id, shapes] if net == "net" && shapes == "shapes" => {
            query.only(&["bbox", "limit"])?;
            let window = query.get("bbox").map(bbox).transpose()?;
            let limit = query.number("limit", limits.max_shapes)?;
            let s = inspect::net_shapes(design, index(), id_of(id)?, window, limit, limits)?;
            Ok(json!({
                "items": s.items.iter().map(|r| json!({
                    "layer": r.layer,
                    "layer_name": r.layer_name,
                    "kind": r.kind,
                    "special": r.special,
                    "rect": r.rect,
                })).collect::<Vec<_>>(),
                "cut": s.cut,
                "limit": limit,
                "bbox": window,
            }))
        }
        [object, kind, id, connections]
            if object == "object" && kind == "instance" && connections == "connections" =>
        {
            query.only(&["after", "limit", "nearest"])?;
            let nearest = query.number("nearest", DEFAULT_NEAREST.min(limits.max_nearest))?;
            let p = inspect::instance_connections(
                design,
                index(),
                id_of(id)?,
                after,
                page,
                nearest,
                limits,
            )?;
            Ok(page_json(&p, connection_json))
        }
        [net, id] if net == "net" => {
            query.only(&["after", "limit"])?;
            let id: u32 = id
                .parse()
                .map_err(|_| ApiError::bad("the id is not a number in range"))?;
            let p = inspect::net_endpoints_in(design, index(), id, after, page, limits)?;
            Ok(page_json(&p, endpoint_json))
        }
        _ => Err(ApiError::not_found("no such route")),
    }
}

/// The check a `check` parameter names.
fn check_param(text: &str) -> Result<Check, ApiError> {
    match text {
        "setup" => Ok(Check::Setup),
        "hold" => Ok(Check::Hold),
        _ => Err(ApiError::bad("`check` is `setup` or `hold`")),
    }
}

/// A name filter of `timing/paths`, no longer than the text limit.
fn name_param(query: &Query, key: &str, config: &Config) -> Result<Option<String>, ApiError> {
    match query.get(key) {
        Some("") => Err(ApiError::bad(&format!("`{key}` is empty"))),
        Some(v) if v.len() > config.limits.max_text => Err(ApiError::bad(&format!(
            "`{key}` is longer than {} bytes",
            config.limits.max_text
        ))),
        Some(v) => Ok(Some(v.to_owned())),
        None => Ok(None),
    }
}

/// A slack bound in ps: a finite number.
fn slack_param(query: &Query, key: &str) -> Result<Option<f64>, ApiError> {
    match query.get(key) {
        None => Ok(None),
        Some(v) => match v.parse::<f64>() {
            Ok(x) if x.is_finite() => Ok(Some(x)),
            _ => Err(ApiError::bad(&format!("`{key}` is not a finite number"))),
        },
    }
}

/// The paths request of `timing/paths`, checked against the limits (never clamped).
fn path_query(query: &Query, config: &Config, list: bool) -> Result<PathQuery, ApiError> {
    query.only(if list {
        &[
            "check",
            "count",
            "skip",
            "from",
            "through",
            "to",
            "clock",
            "slack_min",
            "slack_max",
        ][..]
    } else {
        &[
            "check",
            "from",
            "through",
            "to",
            "clock",
            "slack_min",
            "slack_max",
        ][..]
    })?;
    let check = check_param(
        query
            .get("check")
            .ok_or_else(|| ApiError::bad("`check` is required"))?,
    )?;
    let count: usize = if list {
        query.number("count", config.default_page)?
    } else {
        1
    };
    if count == 0 || count > config.max_paths {
        return Err(ApiError::bad("`count` is zero or above the limit"));
    }
    let skip: usize = if list { query.number("skip", 0)? } else { 0 };
    if skip > config.max_path_walk {
        return Err(ApiError::bad("`skip` is above the limit"));
    }
    let slack_min = slack_param(query, "slack_min")?;
    let slack_max = slack_param(query, "slack_max")?;
    Ok(PathQuery {
        check,
        count,
        skip,
        slack_min,
        slack_max,
        walk: config.max_path_walk,
        from: name_param(query, "from", config)?,
        through: name_param(query, "through", config)?,
        to: name_param(query, "to", config)?,
        clock: name_param(query, "clock", config)?,
        scan: config.max_path_scan,
    })
}

fn timing_state_reply(state: &Value, cid: &str) -> Response<Full<Bytes>> {
    let mut v = json!({"content_id": cid});
    if let (Some(map), Some(src)) = (v.as_object_mut(), state.as_object()) {
        for (k, x) in src {
            map.insert(k.clone(), x.clone());
        }
    }
    json_reply(StatusCode::OK, &v, false)
}

/// The timer of `view`, or the reply that tells why there is none yet: `202` with the state
/// while the build is on its way, `409` with the state when it cannot finish.
fn timer_or_state(view: &View) -> Result<Arc<TimerModel>, Response<Full<Bytes>>> {
    match view.timing.ensure(&view.snapshot) {
        crate::timing::Found::Ready(m) => Ok(m),
        crate::timing::Found::State(s, in_flight) => Err(json_reply(
            if in_flight {
                StatusCode::ACCEPTED
            } else {
                StatusCode::CONFLICT
            },
            &json!({"content_id": view.cid, "state": s}),
            false,
        )),
    }
}

/// The reply of a path request: the body, or the error of the query.
fn timing_answer<T: serde::Serialize>(
    config: &Config,
    cid: &str,
    work: Result<Result<Option<T>, QueryError>, tokio::task::JoinError>,
) -> Response<Full<Bytes>> {
    let query_error = |status, code, d: &sc_api::diag::Diagnostic| {
        error_reply(&ApiError::new(
            status,
            code,
            &format!("{}: {}", d.code().as_str(), d.message),
        ))
    };
    match work {
        Ok(Ok(Some(out))) => {
            let mut body = serde_json::to_value(out).unwrap_or(Value::Null);
            body["content_id"] = json!(cid);
            capped_reply(config, &body)
        }
        Ok(Ok(None)) => error_reply(&ApiError::not_found("there is no such path")),
        Ok(Err(QueryError::Name(d))) => query_error(StatusCode::BAD_REQUEST, "invalid_params", &d),
        Ok(Err(QueryError::Timer(d))) => {
            query_error(StatusCode::INTERNAL_SERVER_ERROR, "internal", &d)
        }
        Ok(Err(QueryError::Busy)) => error_reply(&ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "busy",
            "another request is walking paths of this timer; ask again",
        )),
        Err(_) => error_reply(&ApiError::internal("the query did not finish")),
    }
}

/// A timing body, refused with 413 when its text is over the limit of timing replies.
fn capped_reply(config: &Config, body: &Value) -> Response<Full<Bytes>> {
    let text = body.to_string();
    if text.len() > config.max_timing_bytes {
        return error_reply(&ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "too_large",
            "the reply is larger than the limit of a timing reply; ask for fewer paths",
        ));
    }
    json_text_reply(StatusCode::OK, text, false)
}

/// `GET /v1/{cid}/timing/...`: the state, the summary and the paths. Never waits for the build.
async fn timing_get(
    state: Arc<State>,
    view: Arc<View>,
    rest: Vec<String>,
    query: Query,
) -> Response<Full<Bytes>> {
    let config = &state.hub.config;
    match rest.as_slice() {
        [s] if s == "state" => match query.only(&[]) {
            Ok(()) => timing_state_reply(&view.timing.state(), &view.cid),
            Err(e) => error_reply(&e),
        },
        [s] if s == "summary" => {
            if let Err(e) = query.only(&["check"]) {
                return error_reply(&e);
            }
            let only = match query.get("check").map(check_param).transpose() {
                Ok(c) => c,
                Err(e) => return error_reply(&e),
            };
            let model = match timer_or_state(&view) {
                Ok(m) => m,
                Err(r) => return r,
            };
            let mut body = serde_json::to_value(model.summary()).unwrap_or(Value::Null);
            if let (Some(c), Some(list)) = (only, body["checks"].as_array_mut()) {
                list.retain(|x| x["check"] == c.name());
            }
            body["content_id"] = json!(view.cid);
            capped_reply(config, &body)
        }
        [s] if s == "paths" => {
            let q = match path_query(&query, config, true) {
                Ok(q) => q,
                Err(e) => return error_reply(&e),
            };
            let model = match timer_or_state(&view) {
                Ok(m) => m,
                Err(r) => return r,
            };
            let work = tokio::task::spawn_blocking(move || model.paths(&q));
            timing_answer(config, &view.cid, work.await.map(|r| r.map(Some)))
        }
        [s, n] if s == "path" => {
            let n: usize = match n.parse() {
                Ok(n) if n < config.max_path_walk => n,
                _ => return error_reply(&ApiError::bad("`n` is not a number below the limit")),
            };
            let q = match path_query(&query, config, false) {
                Ok(q) => q,
                Err(e) => return error_reply(&e),
            };
            let model = match timer_or_state(&view) {
                Ok(m) => m,
                Err(r) => return r,
            };
            let cid = view.cid.clone();
            let work = tokio::task::spawn_blocking(move || {
                let index = view.net_index.get(&view.snapshot.design);
                model.path(&view.snapshot.design, index, &q, n)
            });
            match work.await {
                Ok(Ok(None)) => error_reply(&ApiError::not_found("there is no such path")),
                Ok(Ok(Some(p))) => timing_answer(config, &cid, Ok(Ok(Some(p)))),
                Ok(Err(e)) => timing_answer::<()>(config, &cid, Ok(Err(e))),
                Err(_) => error_reply(&ApiError::internal("the query did not finish")),
            }
        }
        _ => error_reply(&ApiError::not_found("no such route")),
    }
}

/// Finds the view of `cid` and answers a timing route.
async fn timing_route(
    state: &Arc<State>,
    cid: &str,
    rest: &[&str],
    query: Query,
) -> Response<Full<Bytes>> {
    let Some(view) = state.hub.view_for(cid) else {
        return error_reply(&ApiError::not_found("unknown content id"));
    };
    let rest: Vec<String> = match rest.iter().map(|s| crate::query::decode(s)).collect() {
        Ok(v) => v,
        Err(e) => return error_reply(&e),
    };
    timing_get(Arc::clone(state), view, rest, query).await
}

/// The JSON object of the query string of a `GET` command request: a value that reads as a
/// number, a boolean, `null`, a list or an object is that, any other value is a string (a name
/// that reads as a number is sent with `POST`).
fn query_params(query: &Query) -> Value {
    let mut map = serde_json::Map::new();
    for (k, v) in query.pairs() {
        let value = match serde_json::from_str::<Value>(v) {
            Ok(
                x @ (Value::Number(_)
                | Value::Bool(_)
                | Value::Null
                | Value::Array(_)
                | Value::Object(_)),
            ) => x,
            _ => Value::String(v.clone()),
        };
        map.insert(k.clone(), value);
    }
    Value::Object(map)
}

/// The status of a command error: bad parameters and unknown names are the caller's (`400`), a
/// busy timer is `429`, any other error of the command is `422`.
fn command_error(d: &sc_api::diag::Diagnostic) -> ApiError {
    let code = d.code().as_str();
    let message = format!("{code}: {}", d.message);
    let (status, kind) = match code {
        "API0001" | "TIM0702" | "TIM0703" => (StatusCode::BAD_REQUEST, "invalid_params"),
        c if c == sc_app::codes::SERVED_TIMER_BUSY.as_str() => {
            (StatusCode::TOO_MANY_REQUESTS, "busy")
        }
        _ => (StatusCode::UNPROCESSABLE_ENTITY, "command_failed"),
    };
    let mut e = ApiError::new(status, kind, &message);
    e.extra = Some(json!({"code": code, "message": d.message}));
    e
}

/// `GET|POST /v1/{cid}/cmd/{name}`: runs the servable query command `name` with `params` on the
/// view `cid` and answers its JSON output with `content_id` added.
///
/// The command runs on the blocking pool in a `Ctx` over the snapshot of the view (read-only,
/// `Db::from_snapshot`), with the registry defaults of the knobs and, for a command that reads
/// the timer, the served timer of the view and its knobs. A command that needs the timer is
/// answered with the timer state (`202` while it builds, `409` when it failed) until the timer is
/// ready; one that does not never starts the build and gets the timer when it is ready. Nothing
/// here is specific to a command.
async fn cmd_run(
    state: &Arc<State>,
    cid: &str,
    name: &str,
    params: Result<Value, ApiError>,
) -> Response<Full<Bytes>> {
    let Some(view) = state.hub.view_for(cid) else {
        return error_reply(&ApiError::not_found("unknown content id"));
    };
    let Some(registry) = state.registry() else {
        return error_reply(&ApiError::internal("the commands are not available"));
    };
    let Some(meta) = registry.command(name).map(|c| c.meta()) else {
        return error_reply(&ApiError::not_found("unknown command"));
    };
    if !meta.servable {
        return error_reply(&ApiError::new(
            StatusCode::FORBIDDEN,
            "not_servable",
            "the command is not servable",
        ));
    }
    let mut params = match params {
        Ok(p) => p,
        Err(e) => return error_reply(&e),
    };
    if params.is_null() {
        params = json!({});
    }
    let model = if meta.needs_timer {
        match timer_or_state(&view) {
            Ok(m) => Some(m),
            Err(r) => return r,
        }
    } else {
        view.timing.peek()
    };
    let config = &state.hub.config;
    let name = name.to_owned();
    let cid = view.cid.clone();
    let work = tokio::task::spawn_blocking(move || {
        let mut knobs = sc_api::knob::KnobValues::new();
        for def in registry.knobs() {
            knobs.insert(def.name.clone(), def.default.clone());
        }
        if let Some(m) = &model {
            for (k, v) in m.knobs().iter() {
                knobs.insert(k.clone(), v.clone());
            }
        }
        let mut ctx = sc_kernel::Ctx::new(sc_db::Db::from_snapshot(&view.snapshot));
        ctx.env.knobs = knobs;
        ctx.env.timer = model.map(|m| m as Arc<dyn std::any::Any + Send + Sync>);
        let cmd = registry
            .command(&name)
            .ok_or_else(|| ApiError::not_found("unknown command"))?;
        cmd.run_json(&mut ctx, params)
            .map_err(|d| command_error(&d))
    });
    match work.await {
        Ok(Ok(mut out)) => {
            if let Value::Object(map) = &mut out {
                map.insert("content_id".to_owned(), json!(cid));
            } else {
                out = json!({"content_id": cid, "result": out});
            }
            capped_reply(config, &out)
        }
        Ok(Err(e)) => error_reply(&e),
        Err(_) => error_reply(&ApiError::internal("the command did not finish")),
    }
}

fn status_json(state: &State) -> Value {
    let hub = &state.hub;
    let (view, previous) = hub.pair();
    let mut v = json!({
        "mode": if state.live.is_some() { "live" } else { "read_only" },
        "instance": state.instance,
        "epoch": view.epoch,
        "content_id": view.cid,
        "changed_tiles": view.changed.as_ref().map(|c| c.iter().map(|t| json!([t.z, t.x, t.y])).collect::<Vec<_>>()),
        "previous_content_id": previous.map(|p| p.cid.clone()),
        "activity": "idle",
        "building": false,
        "readiness": Value::Null,
        "key": Value::Null,
        "command_state": Value::Null,
    });
    if let (Some(live), Some(map)) = (&state.live, v.as_object_mut())
        && let Some(extra) = live.status().as_object()
    {
        for (k, val) in extra {
            map.insert(k.clone(), val.clone());
        }
    }
    v
}

/// `GET /v1/status[?after_epoch=N]`: the state of the server. With `after_epoch` it waits, at most
/// `status_wait`, for a view newer than that epoch.
async fn status_reply(state: &State, query: &Query) -> Result<Value, ApiError> {
    query.only(&["after_epoch"])?;
    if let Some(after) = query.get("after_epoch") {
        let after: u64 = after
            .parse()
            .map_err(|_| ApiError::bad("`after_epoch` is not a number in range"))?;
        let mut rx = state.hub.subscribe();
        let wait = rx.wait_for(|epoch| *epoch > after);
        // A timeout is the normal end of a long poll: the answer is the current state.
        let _ = tokio::time::timeout(state.hub.config.status_wait, wait).await;
    }
    Ok(status_json(state))
}

fn observations_reply(state: &State, query: &Query) -> Result<Value, ApiError> {
    query.only(&["after", "limit"])?;
    let after: u64 = query.number("after", 0)?;
    let config = &state.hub.config;
    let limit: usize = query.number("limit", config.default_page)?;
    if limit == 0 || limit > config.limits.max_page {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_params",
            "page size is zero or above the limit",
        ));
    }
    let Some(live) = &state.live else {
        return Ok(json!({"items": [], "next": after, "first": 0, "gap": false}));
    };
    let (items, next, first) = live.ring().page(after, limit);
    // Events between `after` and the oldest held one are gone.
    let gap = first > after.saturating_add(1);
    let items: Vec<Value> = items
        .into_iter()
        .map(|(n, e)| json!({"seq": n, "event": e}))
        .collect();
    Ok(json!({"items": items, "next": next, "first": first, "gap": gap}))
}

fn read_only() -> ApiError {
    ApiError::new(
        StatusCode::FORBIDDEN,
        "read_only",
        "this server serves a checkpoint and does not run commands (start it with --live)",
    )
}

/// The JSON body of a POST, at most `max_body` bytes.
async fn body_json<T: serde::de::DeserializeOwned>(
    req: Request<Incoming>,
    max: usize,
) -> Result<T, ApiError> {
    let bytes = Limited::new(req.into_body(), max)
        .collect()
        .await
        .map_err(|_| {
            ApiError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                "too_large",
                "the body is too large",
            )
        })?
        .to_bytes();
    serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::bad(&format!("the body is not valid: {e}")))
}

async fn post(state: &State, req: Request<Incoming>, parts: &[&str]) -> Result<Value, ApiError> {
    let max = state.hub.config.max_body;
    match parts {
        ["", "v1", "command"] => {
            let live = state.live.as_ref().ok_or_else(read_only)?;
            live.command(body_json(req, max).await?).await
        }
        ["", "v1", "undo"] => {
            let live = state.live.as_ref().ok_or_else(read_only)?;
            live.undo(body_json(req, max).await?).await
        }
        ["", "v1", "redo"] => {
            let live = state.live.as_ref().ok_or_else(read_only)?;
            live.redo(body_json(req, max).await?).await
        }
        ["", "v1", cid, "timing", action] => {
            let view = state
                .hub
                .view_for(cid)
                .ok_or_else(|| ApiError::not_found("unknown content id"))?;
            match *action {
                "cancel" => {
                    let cancelled = view.timing.cancel();
                    Ok(
                        json!({"content_id": view.cid, "cancelled": cancelled, "state": view.timing.state()}),
                    )
                }
                "rerun" => {
                    view.timing.start(&view.snapshot, true);
                    Ok(json!({"content_id": view.cid, "state": view.timing.state()}))
                }
                _ => Err(ApiError::not_found("no such route")),
            }
        }
        ["", "v1", "cancel"] => {
            let live = state.live.as_ref().ok_or_else(read_only)?;
            live.cancel()?;
            Ok(json!({"cancelled": true}))
        }
        _ => Err(ApiError::not_found("no such route")),
    }
}

/// Routes one request. Tiles and metadata are answered inline (a slice of the memory map);
/// queries go to the blocking pool; commands go to the session thread.
pub(crate) async fn route(state: Arc<State>, req: Request<Incoming>) -> Response<Full<Bytes>> {
    let is_post = req.method() == Method::POST;
    if req.method() != Method::GET && !is_post {
        let mut r = error_reply(&ApiError::new(
            StatusCode::METHOD_NOT_ALLOWED,
            "method_not_allowed",
            "only GET and POST are served",
        ));
        r.headers_mut()
            .insert(ALLOW, HeaderValue::from_static("GET, POST"));
        return r;
    }
    let config = &state.hub.config;
    let length = req.uri().path().len() + req.uri().query().map_or(0, str::len);
    if length > config.max_uri {
        return error_reply(&ApiError::new(
            StatusCode::URI_TOO_LONG,
            "uri_too_long",
            "the request target is too long",
        ));
    }
    let path = req.uri().path().to_owned();
    let parts: Vec<&str> = path.split('/').collect();
    if is_post && let ["", "v1", cid, "cmd", name] = parts.as_slice() {
        let params = body_json::<Value>(req, config.max_body).await;
        return cmd_run(&state, cid, name, params).await;
    }
    if is_post {
        return match post(&state, req, &parts).await {
            Ok(v) => json_reply(StatusCode::OK, &v, false),
            Err(e) => error_reply(&e),
        };
    }
    let query = match Query::parse(req.uri().query()) {
        Ok(q) => q,
        Err(e) => return error_reply(&e),
    };
    match parts.as_slice() {
        ["", "v1", "meta"] => sc_tiles::serve::meta_reply(&state.hub.current().archive),
        ["", "v1", "status"] => match status_reply(&state, &query).await {
            Ok(v) => json_reply(StatusCode::OK, &v, false),
            Err(e) => error_reply(&e),
        },
        ["", "v1", "history"] => {
            if let Err(e) = query.only(&[]) {
                return error_reply(&e);
            }
            let v = state.live.as_ref().map_or_else(
                || json!({"max_accepted_commands": 0, "records": [], "command_state": null}),
                |l| l.history(),
            );
            json_reply(StatusCode::OK, &v, false)
        }
        ["", "v1", "observations"] => match observations_reply(&state, &query) {
            Ok(v) => json_reply(StatusCode::OK, &v, false),
            Err(e) => error_reply(&e),
        },
        ["", "v1", "t", cid, rest @ ..] => {
            let inm = req
                .headers()
                .get(IF_NONE_MATCH)
                .and_then(|v| v.to_str().ok());
            // A batch has three address parts and `g`; a single blob has the group in front.
            let batch = rest.len() == 3;
            let raw = req.uri().query();
            let list = raw.and_then(|q| q.strip_prefix("g="));
            if raw.is_some() && (!batch || list.is_none() || list.is_some_and(|l| l.contains('&')))
            {
                return sc_tiles::serve::reply(
                    StatusCode::BAD_REQUEST,
                    "only a batch takes a query, and it is g=<groups>\n",
                );
            }
            match state.hub.view_for(cid) {
                Some(view) if batch => {
                    sc_tiles::serve::batch_reply(&view.archive, cid, rest, list, inm)
                }
                Some(view) => sc_tiles::serve::tile_reply(&view.archive, cid, rest, inm),
                None => error_reply(&ApiError::not_found("unknown content id")),
            }
        }
        ["", "v1", cid, "cmd", name] => cmd_run(&state, cid, name, Ok(query_params(&query))).await,
        ["", "v1", cid, "timing", rest @ ..] => timing_route(&state, cid, rest, query).await,
        ["", "v1", cid, rest @ ..] if !rest.is_empty() => {
            let Some(view) = state.hub.view_for(cid) else {
                return error_reply(&ApiError::not_found("unknown content id"));
            };
            let rest: Vec<String> = match rest.iter().map(|s| crate::query::decode(s)).collect() {
                Ok(v) => v,
                Err(e) => return error_reply(&e),
            };
            let st = Arc::clone(&state);
            let work = tokio::task::spawn_blocking(move || {
                inspect_reply(&view, &st.hub.config, &rest, &query)
            });
            match work.await {
                Ok(Ok(v)) => json_reply(StatusCode::OK, &v, true),
                Ok(Err(e)) => error_reply(&e),
                Err(_) => error_reply(&ApiError::internal("the query did not finish")),
            }
        }
        _ => error_reply(&ApiError::not_found("no such route")),
    }
}
