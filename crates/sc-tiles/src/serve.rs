//! The replies of the tile routes, used by the server of `sc-server`.
//!
//! `GET /v1/meta` gives the archive header as JSON. `GET /v1/t/{content_id}/{z}/{x}/{y}` gives the
//! compressed tile, immutable and cacheable, with the tile hash as `ETag`. Tiles are served from
//! the memory map.

use http_body_util::Full;
use hyper::body::Bytes;
use hyper::header::{CACHE_CONTROL, CONTENT_TYPE, ETAG};
use hyper::{Response, StatusCode};

use crate::{Archive, TileId};

const IMMUTABLE: &str = "public, max-age=31536000, immutable";

use crate::hex;

/// A reply with a fixed text body.
#[must_use]
pub fn reply(status: StatusCode, body: &'static str) -> Response<Full<Bytes>> {
    let mut r = Response::new(Full::new(Bytes::from_static(body.as_bytes())));
    *r.status_mut() = status;
    r
}

fn tile_id(parts: &[&str]) -> Option<TileId> {
    let [z, x, y] = parts else { return None };
    Some(TileId {
        z: z.parse().ok()?,
        x: x.parse().ok()?,
        y: y.parse().ok()?,
    })
}

/// The reply to `GET /v1/meta`.
#[must_use]
pub fn meta_reply(archive: &Archive) -> Response<Full<Bytes>> {
    let mut r = Response::new(Full::new(Bytes::from(archive.meta().to_json())));
    r.headers_mut().insert(
        CONTENT_TYPE,
        hyper::header::HeaderValue::from_static("application/json"),
    );
    r
}

/// The reply to `GET /v1/t/{cid}/{z}/{x}/{y}`: 200 with the tile, 304 for a fresh `ETag`, 204 for a
/// tile the pyramid does not have (empty), 404 for another content id or a bad address. `cid` is
/// the content id of the request, `cid` is the content id of the request and `rest` the
/// three address parts. `if_none_match` is the request header, if any.
#[must_use]
pub fn tile_reply(
    archive: &Archive,
    cid: &str,
    rest: &[&str],
    if_none_match: Option<&str>,
) -> Response<Full<Bytes>> {
    if !cid.eq_ignore_ascii_case(&hex(&archive.meta().content_id)) {
        return reply(StatusCode::NOT_FOUND, "unknown content id\n");
    }
    let Some(id) = tile_id(rest) else {
        return reply(StatusCode::NOT_FOUND, "bad tile address\n");
    };
    let (Some(bytes), Some(hash)) = (archive.get(id), archive.hash(id)) else {
        // An empty tile is an answer of the pyramid (204), not a missing address (404), so a
        // client that asks an id the server no longer has can tell the two apart.
        let mut r = Response::new(Full::new(Bytes::new()));
        *r.status_mut() = StatusCode::NO_CONTENT;
        r.headers_mut().insert(
            CACHE_CONTROL,
            hyper::header::HeaderValue::from_static(IMMUTABLE),
        );
        return r;
    };
    let etag = format!("\"{}\"", hex(&hash));
    let fresh = if_none_match.is_some_and(|v| v == "*" || v.split(',').any(|t| t.trim() == etag));
    let mut r = if fresh {
        let mut r = Response::new(Full::new(Bytes::new()));
        *r.status_mut() = StatusCode::NOT_MODIFIED;
        r
    } else {
        Response::new(Full::new(Bytes::copy_from_slice(bytes)))
    };
    let h = r.headers_mut();
    h.insert(
        CACHE_CONTROL,
        hyper::header::HeaderValue::from_static(IMMUTABLE),
    );
    if let Ok(v) = hyper::header::HeaderValue::from_str(&etag) {
        h.insert(ETAG, v);
    }
    if !fresh {
        h.insert(
            CONTENT_TYPE,
            hyper::header::HeaderValue::from_static("application/octet-stream"),
        );
    }
    r
}
