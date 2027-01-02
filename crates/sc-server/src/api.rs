//! The routes: tiles and metadata from `sc-tiles`, inspection queries from `sc-app`.

use std::sync::Arc;

use craft_cmd_base::served::ServedModel;
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::{Bytes, Incoming};
use hyper::header::{ALLOW, CACHE_CONTROL, CONTENT_TYPE, HeaderValue, IF_NONE_MATCH};
use hyper::{Method, Request, Response, StatusCode};
use sc_app::served::JobKey;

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

fn job_state_reply(key: JobKey, state: &Value, cid: &str) -> Response<Full<Bytes>> {
    let mut v = json!({"content_id": cid, "job": key.text()});
    if let (Some(map), Some(src)) = (v.as_object_mut(), state.as_object()) {
        for (k, x) in src {
            map.insert(k.clone(), x.clone());
        }
    }
    json_reply(StatusCode::OK, &v, false)
}

/// The model of job `key` of `view`, or the reply that tells why there is none yet: `202` with
/// the state while the build is on its way, `409` with the state when it cannot finish.
fn model_or_state(view: &View, key: JobKey) -> Result<Arc<dyn ServedModel>, Response<Full<Bytes>>> {
    match view.jobs.get(key).ensure(&view.snapshot) {
        crate::job::Found::Ready(m) => Ok(m),
        crate::job::Found::State(s, in_flight) => Err(json_reply(
            if in_flight {
                StatusCode::ACCEPTED
            } else {
                StatusCode::CONFLICT
            },
            &json!({"content_id": view.cid, "job": key.text(), "state": s}),
            false,
        )),
    }
}

/// Writer that rejects any write that would push the encoded reply past `limit` bytes, so an
/// oversized JSON value never allocates its full text before returning 413.
struct CappedWriter {
    buf: Vec<u8>,
    limit: usize,
    exceeded: bool,
}

impl std::io::Write for CappedWriter {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        if self.buf.len().saturating_add(data.len()) > self.limit {
            self.exceeded = true;
            return Err(std::io::Error::other("reply exceeds limit"));
        }
        self.buf.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// A timing body, refused with 413 when its text is over the limit of timing replies.
fn capped_reply(config: &Config, body: &Value) -> Response<Full<Bytes>> {
    let mut writer = CappedWriter {
        buf: Vec::new(),
        limit: config.max_timing_bytes,
        exceeded: false,
    };
    if let Err(e) = serde_json::to_writer(&mut writer, body) {
        if writer.exceeded {
            return error_reply(&ApiError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                "too_large",
                &format!(
                    "the reply is larger than the limit of {} bytes; ask for fewer items (a smaller `limit`, fewer paths, or names that are shorter)",
                    config.max_timing_bytes
                ),
            ));
        }
        return error_reply(&ApiError::internal(&format!(
            "cannot encode reply as JSON: {e}"
        )));
    }
    let text = String::from_utf8(writer.buf).unwrap_or_default();
    json_text_reply(StatusCode::OK, text, false)
}

/// The job of a route, from the key text in it (`timing`, `drc:all`).
fn job_key(text: &str) -> Result<JobKey, ApiError> {
    JobKey::parse(text).ok_or_else(|| ApiError::not_found("no such job"))
}

/// `GET /v1/{cid}/job/{key}/state`: the state of a job of the view. Never waits for the build and
/// never starts it. What the job computes is asked with the commands (`cmd/{name}`).
fn job_route(state: &Arc<State>, cid: &str, rest: &[&str], query: &Query) -> Response<Full<Bytes>> {
    let Some(view) = state.hub.view_for(cid) else {
        return error_reply(&ApiError::not_found("unknown content id"));
    };
    let rest: Vec<String> = match rest.iter().map(|s| crate::query::decode(s)).collect() {
        Ok(v) => v,
        Err(e) => return error_reply(&e),
    };
    match rest.as_slice() {
        [key, s] if s == "state" => match (job_key(key), query.only(&[])) {
            (Ok(k), Ok(())) => job_state_reply(k, &view.jobs.get(k).state(), &view.cid),
            (Err(e), _) | (_, Err(e)) => error_reply(&e),
        },
        _ => error_reply(&ApiError::not_found("no such route")),
    }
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

/// The status of a command error: a request the caller can change (parameters that do not decode,
/// an unknown name, a page, scan or walk above the limit, a file to write) is `400`, a busy timer
/// is `429`, the markers of a check that has not run are `409`, any other error of the command
/// is `422`.
fn command_error(d: &craft_api::diag::Diagnostic) -> ApiError {
    use craft_cmd_base::codes::SERVED_TIMER_BUSY;
    use sc_app::codes::{
        QUERY_NO_CLOCK, QUERY_NO_PIN, QUERY_PAGE_LIMIT, QUERY_SCAN_LIMIT, QUERY_WALK_LIMIT,
    };
    let code = d.code();
    let message = format!("{}: {}", code.as_str(), d.message);
    let bad_request = [
        craft_api::diag::API0001,
        QUERY_NO_PIN,
        QUERY_NO_CLOCK,
        QUERY_PAGE_LIMIT,
        QUERY_WALK_LIMIT,
        QUERY_SCAN_LIMIT,
    ];
    let (status, kind) = if bad_request.contains(code)
        || *code == craft_cmd_base::codes::INSPECT_INVALID
        || *code == sc_cmd_view::codes::INSPECT_BUDGET
        || *code == craft_cmd_base::codes::INSPECT_AMBIGUOUS
    {
        (StatusCode::BAD_REQUEST, "invalid_params")
    } else if *code == craft_cmd_base::codes::INSPECT_NOT_FOUND
        || *code == sc_cmd_view::codes::HIER_NONE
    {
        (StatusCode::NOT_FOUND, "not_found")
    } else if *code == SERVED_TIMER_BUSY {
        (StatusCode::TOO_MANY_REQUESTS, "busy")
    } else if *code == sc_app::codes::SERVED_NO_FILE {
        (StatusCode::BAD_REQUEST, "invalid_params")
    } else if *code == sc_app::codes::SERVED_DRC_NOT_RUN {
        (StatusCode::CONFLICT, "not_ready")
    } else {
        (StatusCode::UNPROCESSABLE_ENTITY, "command_failed")
    };
    let mut e = ApiError::new(status, kind, &message);
    e.extra = Some(json!({"code": code.as_str(), "message": d.message}));
    e
}

/// The job a servable command reads: the timer, or the job its parameters name.
fn needed_job(
    registry: &sc_app::Registry,
    meta: &craft_api::command::CommandMeta,
    name: &str,
    params: &Value,
) -> Result<Option<JobKey>, Response<Full<Bytes>>> {
    if meta.needs_timer() {
        return Ok(Some(JobKey::Timing));
    }
    if meta.serving != craft_api::command::Serving::Job {
        return Ok(None);
    }
    let named = registry
        .command(name)
        .map_or(Ok(None), |c| c.served_job_json(params));
    match named {
        Ok(Some(text)) => JobKey::parse(&text)
            .map(Some)
            .ok_or_else(|| error_reply(&ApiError::internal("the command names no job"))),
        Ok(None) => Ok(None),
        Err(d) => Err(error_reply(&command_error(&d))),
    }
}

/// `GET|POST /v1/{cid}/cmd/{name}`: runs the servable query command `name` with `params` on the
/// view `cid` and answers its JSON output with `content_id` added.
///
/// The command runs on the blocking pool in a `Ctx` over the snapshot of the view (read-only,
/// `Db::from_snapshot`), with the registry defaults of the knobs, the knobs of the view and the
/// models of the jobs of the view that are ready (`Env::provided`).
/// A command that needs a job (the timer, or the job its parameters name) is answered with the
/// state of that job (`202` while it builds, `409` when it failed) until the model is ready; one
/// that does not never starts a build. Nothing here is specific to a command.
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
    let Some(meta) = registry
        .command(name)
        .map(craft_api::command::ErasedCommand::meta)
    else {
        return error_reply(&ApiError::not_found("unknown command"));
    };
    if !meta.servable() {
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
    // Parameters that do not decode are the caller's, whatever the state of the timer.
    if let Some(cmd) = registry.command(name)
        && let Err(d) = cmd.validate_json(&params)
    {
        return error_reply(&command_error(&d));
    }
    let needed = match needed_job(&registry, &meta, name, &params) {
        Ok(k) => k,
        Err(r) => return r,
    };
    if let Some(k) = needed
        && let Err(r) = model_or_state(&view, k)
    {
        return r;
    }
    let served = view.jobs.ready();
    let config = &state.hub.config;
    let limits = craft_kernel::QueryLimits {
        max_page: config.limits.max_page,
        max_scan: config.max_scan,
        max_text: config.limits.max_text,
        max_nearest: config.limits.max_nearest,
        max_shapes: config.limits.max_shapes,
        max_work: config.max_work,
    };
    let net_index = Arc::clone(&view.net_index);
    let object_index = Arc::clone(&view.object_index);
    let hier = Arc::clone(&view.hier);
    let name = name.to_owned();
    let cid = view.cid.clone();
    let work = tokio::task::spawn_blocking(move || {
        let mut knobs = craft_api::knob::KnobValues::new();
        for def in registry.knobs() {
            knobs.insert(def.name.clone(), def.default.clone());
        }
        // The knobs of the view: the ones its timer is built with, so a command gives one answer
        // for a content id whether or not the timer is built.
        for (k, v) in view.knobs.iter() {
            knobs.insert(k.clone(), v.clone());
        }
        let mut ctx = craft_kernel::Ctx::new(craft_db::Db::from_snapshot(&view.snapshot));
        ctx.env.knobs = knobs;
        for (k, m) in served {
            m.provide(&k, &mut ctx.env.provided);
        }
        ctx.env.query_limits = Some(limits);
        ctx.env.served_view = true;
        ctx.env.provided.put(net_index);
        ctx.env.provided.put(object_index);
        ctx.env.provided.put(hier);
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

/// `POST /v1/{cid}/cmd/{name}`: the parameters are the JSON body.
async fn cmd_post(
    state: &Arc<State>,
    req: Request<Incoming>,
    cid: &str,
    name: &str,
) -> Response<Full<Bytes>> {
    let params = body_json::<Value>(
        req,
        state.hub.config.max_body,
        state.hub.config.header_timeout,
    )
    .await;
    cmd_run(state, cid, name, params).await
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

/// The JSON body of a POST, at most `max_body` bytes and read within `timeout`.
async fn body_json<T: serde::de::DeserializeOwned>(
    req: Request<Incoming>,
    max: usize,
    timeout: std::time::Duration,
) -> Result<T, ApiError> {
    let collected = tokio::time::timeout(timeout, Limited::new(req.into_body(), max).collect())
        .await
        .map_err(|_| {
            ApiError::new(
                StatusCode::REQUEST_TIMEOUT,
                "timeout",
                "the request body timed out",
            )
        })?;
    let bytes = collected
        .map_err(|e| {
            if e.is::<http_body_util::LengthLimitError>() {
                ApiError::new(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "too_large",
                    "the body is too large",
                )
            } else {
                ApiError::bad(&format!("cannot read the body: {e}"))
            }
        })?
        .to_bytes();
    serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::bad(&format!("the body is not valid: {e}")))
}

async fn post(state: &State, req: Request<Incoming>, parts: &[&str]) -> Result<Value, ApiError> {
    let max = state.hub.config.max_body;
    let timeout = state.hub.config.header_timeout;
    match parts {
        ["", "v1", "command"] => {
            let live = state.live.as_ref().ok_or_else(read_only)?;
            live.command(body_json(req, max, timeout).await?).await
        }
        ["", "v1", "undo"] => {
            let live = state.live.as_ref().ok_or_else(read_only)?;
            live.undo(body_json(req, max, timeout).await?).await
        }
        ["", "v1", "redo"] => {
            let live = state.live.as_ref().ok_or_else(read_only)?;
            live.redo(body_json(req, max, timeout).await?).await
        }
        ["", "v1", cid, "job", key, action] => {
            let view = state
                .hub
                .view_for(cid)
                .ok_or_else(|| ApiError::not_found("unknown content id"))?;
            let k = job_key(&crate::query::decode(key)?)?;
            let job = view.jobs.get(k);
            match *action {
                "cancel" => {
                    let cancelled = job.cancel();
                    Ok(
                        json!({"content_id": view.cid, "job": k.text(), "cancelled": cancelled, "state": job.state()}),
                    )
                }
                "rerun" => {
                    job.start(&view.snapshot, true);
                    Ok(json!({"content_id": view.cid, "job": k.text(), "state": job.state()}))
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
#[allow(clippy::too_many_lines, reason = "one arm per route")]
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
        return cmd_post(&state, req, cid, name).await;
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
        ["", "v1", "meta"] => sc_tiles::serve::meta_reply(state.hub.current().tiles.meta()),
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
                Some(view) => tile_route(view, cid, rest, list, inm).await,
                None => error_reply(&ApiError::not_found("unknown content id")),
            }
        }
        ["", "v1", cid, "cmd", name] => cmd_run(&state, cid, name, Ok(query_params(&query))).await,
        ["", "v1", cid, "job", rest @ ..] => job_route(&state, cid, rest, &query),
        _ => error_reply(&ApiError::not_found("no such route")),
    }
}

/// The reply to a tile request to `view`: `rest` is the address, `list` the groups of a batch.
async fn tile_route(
    view: Arc<crate::hub::View>,
    cid: &str,
    rest: &[&str],
    list: Option<&str>,
    if_none_match: Option<&str>,
) -> Response<Full<Bytes>> {
    use crate::hub::Tiles;
    use sc_tiles::serve::{OneTile, address, batch_reply, reply, tile_reply, tile_reply_with};
    let batch = rest.len() == 3;
    if !batch && rest.first().is_some_and(|g| lazy_group(g)) {
        let rest: Vec<String> = rest.iter().map(|s| (*s).to_string()).collect();
        let inm = if_none_match.map(str::to_string);
        let cid = cid.to_string();
        // The tile is made from the timer's aggregates: CPU work, off the reactor.
        return tokio::task::spawn_blocking(move || {
            let rest: Vec<&str> = rest.iter().map(String::as_str).collect();
            // The groups made on request are not layout tiles: only the grid is read.
            let tiles = OneTile {
                meta: view.tiles.meta(),
                tile: &sc_tiles::TileBlobs::empty(sc_tiles::TileId { z: 0, x: 0, y: 0 }),
            };
            tile_reply_with(&tiles, &cid, &rest, inm.as_deref(), &|g, id| {
                lazy_tile(&view, g, id)
            })
        })
        .await
        .unwrap_or_else(|_| {
            reply(
                StatusCode::INTERNAL_SERVER_ERROR,
                "the tile could not be made\n",
            )
        });
    }
    match &view.tiles {
        Tiles::Pyramid(archive) if batch => batch_reply(&**archive, cid, rest, list, if_none_match),
        Tiles::Pyramid(archive) => tile_reply(&**archive, cid, rest, if_none_match),
        Tiles::OnDemand(tiles) => {
            let meta = tiles.meta();
            // A bad address or list is refused below without a build.
            let known = !batch
                || list.is_some_and(|l| sc_tiles::frames::parse_groups(l, &meta.groups).is_some());
            let tile = match address(rest).filter(|_| known) {
                Some(id) => tiles.tile(id).await,
                None => Some(Arc::new(sc_tiles::TileBlobs::empty(sc_tiles::TileId {
                    z: 0,
                    x: 0,
                    y: 0,
                }))),
            };
            let Some(tile) = tile else {
                let why = tiles.failure().map_or(String::new(), |w| format!(": {w}"));
                let body = format!("the tile could not be made{why}\n");
                let mut r = Response::new(Full::new(Bytes::from(body)));
                *r.status_mut() = StatusCode::INTERNAL_SERVER_ERROR;
                return r;
            };
            let one = OneTile { meta, tile: &tile };
            if batch {
                batch_reply(&one, cid, rest, list, if_none_match)
            } else {
                tile_reply(&one, cid, rest, if_none_match)
            }
        }
    }
}

/// The group of the clock tree layer: `ctree-<build>`, the build of the timer the arrivals are
/// from, so a timer made again after a failure, or a new view, is another group.
const CTREE_GROUP: &str = "ctree-";
/// The groups of the rule check layer: `drc-<scope>-<build>` for the markers and
/// `drcbin-<scope>-<build>` for the bins, the build of the job of that scope.
const DRC_GROUP: &str = "drc-";
const DRC_BIN_GROUP: &str = "drcbin-";
/// The group of the hierarchy colour layer: `hier-<digest>`, the digest of the colours and the
/// selection it draws (`view.colour`).
const HIER_GROUP: &str = "hier-";
/// The group of the route map layer: `route-<source>-<build>`, the build of the job `route`; the
/// only source is `groute`, the stored global route.
const ROUTE_GROUP: &str = "route-";

/// Whether `group` is a layer made on request from a job of the view.
fn lazy_group(group: &str) -> bool {
    [
        CTREE_GROUP,
        DRC_GROUP,
        DRC_BIN_GROUP,
        HIER_GROUP,
        ROUTE_GROUP,
    ]
    .iter()
    .any(|p| group.starts_with(p))
}

/// The build number at the end of a lazy group name: digits without a leading zero.
fn build_of(text: &str) -> Option<u64> {
    (!text.is_empty()
        && text.bytes().all(|b| b.is_ascii_digit())
        && (text.len() == 1 || !text.starts_with('0')))
    .then(|| text.parse::<u64>().ok())
    .flatten()
}

/// The model of job `key` of `view` if `build` is its current build. A group that names another
/// build is unknown: the viewer reads the state of the job for the current one.
fn model_of_build(
    view: &crate::hub::View,
    key: JobKey,
    build: u64,
) -> Option<Arc<dyn ServedModel>> {
    view.jobs
        .get(key)
        .peek_build()
        .filter(|(b, _)| *b == build)
        .map(|(_, m)| m)
}

/// A tile of a layer made on request: the clock tree or the rule check.
fn lazy_tile(view: &crate::hub::View, group: &str, id: sc_tiles::TileId) -> sc_tiles::serve::Lazy {
    use sc_tiles::serve::Lazy;
    if let Some(b) = group.strip_prefix(CTREE_GROUP) {
        return ctree_tile(view, b, id);
    }
    if let Some(digest) = group.strip_prefix(HIER_GROUP) {
        return hier_tile(view, digest, id);
    }
    if let Some(rest) = group.strip_prefix(ROUTE_GROUP) {
        return route_tile(view, rest, id);
    }
    let (bins, rest) = match group.strip_prefix(DRC_BIN_GROUP) {
        Some(r) => (true, r),
        None => match group.strip_prefix(DRC_GROUP) {
            Some(r) => (false, r),
            None => return Lazy::Unknown,
        },
    };
    let Some((scope, b)) = rest.split_once('-') else {
        return Lazy::Unknown;
    };
    let (Some(key), Some(build)) = (JobKey::parse(&format!("drc:{scope}")), build_of(b)) else {
        return Lazy::Unknown;
    };
    let Some(model) = model_of_build(view, key, build)
        .and_then(|m| m.into_any().downcast::<sc_app::served_drc::DrcModel>().ok())
    else {
        return Lazy::Unknown;
    };
    let world = view.tiles.meta().world;
    let tile = if bins {
        Ok(model.bin_tile(&world, id))
    } else {
        model.marker_tile(&world, id)
    };
    match tile {
        Ok(t) if t.markers.is_empty() && t.bins.is_empty() => Lazy::Empty,
        Ok(t) => Lazy::Blob(sc_tiles::drc::encode(&t)),
        Err(_) => Lazy::Failed,
    }
}

/// The route map tile `id` of `view` for `groute-<build>`: nothing for another source or a build
/// that is not the current one.
fn route_tile(view: &crate::hub::View, rest: &str, id: sc_tiles::TileId) -> sc_tiles::serve::Lazy {
    use sc_tiles::serve::Lazy;
    let Some(model) = rest
        .strip_prefix("groute-")
        .and_then(build_of)
        .and_then(|build| model_of_build(view, JobKey::RouteMap, build))
        .and_then(|m| {
            m.into_any()
                .downcast::<sc_app::route_map::RouteMapModel>()
                .ok()
        })
    else {
        return Lazy::Unknown;
    };
    let t = model.tile(&view.tiles.meta().world, id);
    if t.cells.is_empty() {
        Lazy::Empty
    } else {
        Lazy::Blob(sc_tiles::heat::encode(&t))
    }
}

/// The clock tree tile `id` of `view` for the build text `b`: nothing when it names a build that
/// is not the current one, no tree or no timer.
fn ctree_tile(view: &crate::hub::View, b: &str, id: sc_tiles::TileId) -> sc_tiles::serve::Lazy {
    use sc_tiles::serve::Lazy;
    let Some(model) = build_of(b)
        .and_then(|build| model_of_build(view, JobKey::Timing, build))
        .and_then(|m| {
            m.into_any()
                .downcast::<sc_app::served_timing::TimerModel>()
                .ok()
        })
    else {
        return Lazy::Unknown;
    };
    let job = craft_kernel::Job::default();
    match sc_app::ctree_tiles::tile(&view.snapshot, &model, &view.tiles.meta().world, id, &job) {
        Ok(Some(bytes)) => Lazy::Blob(bytes),
        Ok(None) => Lazy::Empty,
        Err(e) if e.code() == craft_cmd_base::codes::SERVED_TIMER_BUSY => Lazy::Busy,
        Err(_) => Lazy::Failed,
    }
}

/// The hierarchy colour tile `id` of `view` for the state named by `digest`: nothing for a digest
/// that is not the current or a recent state of the view, or a design without a recorded hierarchy.
fn hier_tile(view: &crate::hub::View, digest: &str, id: sc_tiles::TileId) -> sc_tiles::serve::Lazy {
    use sc_tiles::serve::Lazy;
    let world = view.tiles.meta().world;
    match view.hier.tile(&view.snapshot.design, digest, &world, id) {
        Ok(None) => Lazy::Unknown,
        Ok(Some(None)) => Lazy::Empty,
        Ok(Some(Some(bytes))) => Lazy::Blob(bytes),
        Err(_) => Lazy::Failed,
    }
}

#[cfg(test)]
mod capped_writer_tests {
    use super::*;

    #[test]
    fn capped_writer_stops_at_limit_without_buffering_the_whole_value() {
        let cfg = Config {
            max_timing_bytes: 64,
            ..Config::default()
        };
        let big = json!({ "items": vec!["x".repeat(100); 50] });
        let mut w = CappedWriter {
            buf: Vec::new(),
            limit: cfg.max_timing_bytes,
            exceeded: false,
        };
        assert!(serde_json::to_writer(&mut w, &big).is_err());
        assert!(w.exceeded);
        assert!(w.buf.len() <= cfg.max_timing_bytes);
        let resp = capped_reply(&cfg, &big);
        assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);
        let small = json!({ "ok": true });
        let resp = capped_reply(&cfg, &small);
        assert_eq!(resp.status(), StatusCode::OK);
    }
}
