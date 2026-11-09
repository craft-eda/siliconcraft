//! The replies of the tile routes, used by the server of `sc-server`.
//!
//! `GET /v1/meta` gives the archive header as JSON. `GET /v1/t/{content_id}/{group}/{z}/{x}/{y}`
//! gives the compressed blob of a group of a tile (`p` for the placement layers, else the index
//! of a technology layer), immutable and cacheable, with the blob hash as `ETag`.
//! `GET /v1/t/{content_id}/{z}/{x}/{y}?g=<groups>` gives the blobs of several groups of one tile in
//! one body (see [`crate::frames`]); `g` lists groups, ascending and unique, as the meta names
//! them. Blobs are served from the memory map.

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

fn tile_id(parts: &[&str]) -> Option<(u16, TileId)> {
    let [g, z, x, y] = parts else { return None };
    Some((
        crate::parse_group(g)?,
        TileId {
            z: z.parse().ok()?,
            x: x.parse().ok()?,
            y: y.parse().ok()?,
        },
    ))
}

fn tile_xyz(parts: &[&str]) -> Option<TileId> {
    let [level, col, row] = parts else {
        return None;
    };
    Some(TileId {
        z: level.parse().ok()?,
        x: col.parse().ok()?,
        y: row.parse().ok()?,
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

/// The reply to `GET /v1/t/{cid}/{group}/{z}/{x}/{y}`: 200 with the blob, 304 for a fresh `ETag`,
/// 204 for a blob the pyramid does not have (empty), 404 for another content id or a bad address.
/// `cid` is the content id of the request and `rest` the four address parts (group, z, x, y). `if_none_match` is the request header, if any.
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
    let Some((group, id)) = tile_id(rest) else {
        return reply(StatusCode::NOT_FOUND, "bad tile address\n");
    };
    let (Some(bytes), Some(hash)) = (archive.get(id, group), archive.hash(id, group)) else {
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

/// The body of a batch reply for `groups` of tile `id` and its `ETag` (quoted): a hash over the
/// groups and their blob hashes.
#[must_use]
pub fn batch_parts(archive: &Archive, id: TileId, groups: &[u16]) -> (Vec<u8>, String) {
    let mut tag = blake3::Hasher::new();
    let mut body = Vec::new();
    for &g in groups {
        let blob = archive.get(id, g).zip(archive.hash(id, g));
        tag.update(&g.to_le_bytes());
        tag.update(&blob.map_or([0; 16], |b| b.1));
        crate::frames::encode_frame(&mut body, g, blob);
    }
    (
        body,
        format!("\"{}\"", hex(&tag.finalize().as_bytes()[..16])),
    )
}

/// The reply to `GET /v1/t/{cid}/{z}/{x}/{y}?g=<groups>`: 200 with one frame per requested group
/// (an empty blob is a frame marked empty, so the reply is never 204), 304 for a fresh `ETag` (a
/// hash over the requested blob hashes), 400 for a `g` that is not a list of known groups in
/// ascending order without repeats, 404 for another content id or a bad address. `groups` is the
/// value of `g`, if the request had one.
#[must_use]
pub fn batch_reply(
    archive: &Archive,
    cid: &str,
    rest: &[&str],
    groups: Option<&str>,
    if_none_match: Option<&str>,
) -> Response<Full<Bytes>> {
    if !cid.eq_ignore_ascii_case(&hex(&archive.meta().content_id)) {
        return reply(StatusCode::NOT_FOUND, "unknown content id\n");
    }
    let Some(id) = tile_xyz(rest) else {
        return reply(StatusCode::NOT_FOUND, "bad tile address\n");
    };
    let Some(list) = groups else {
        return reply(
            StatusCode::BAD_REQUEST,
            "a batch request needs g=<groups>\n",
        );
    };
    let Some(groups) = crate::frames::parse_groups(list, &archive.meta().groups) else {
        return reply(
            StatusCode::BAD_REQUEST,
            "g is a list of known groups, ascending, without repeats\n",
        );
    };
    let (body, etag) = batch_parts(archive, id, &groups);
    let fresh =
        if_none_match.is_some_and(|v| v == "*" || v.split(',').any(|tag| tag.trim() == etag));
    let mut out = if fresh {
        let mut empty = Response::new(Full::new(Bytes::new()));
        *empty.status_mut() = StatusCode::NOT_MODIFIED;
        empty
    } else {
        let mut full = Response::new(Full::new(Bytes::from(body)));
        full.headers_mut().insert(
            CONTENT_TYPE,
            hyper::header::HeaderValue::from_static("application/octet-stream"),
        );
        full
    };
    let headers = out.headers_mut();
    headers.insert(
        CACHE_CONTROL,
        hyper::header::HeaderValue::from_static(IMMUTABLE),
    );
    if let Ok(value) = hyper::header::HeaderValue::from_str(&etag) {
        headers.insert(ETAG, value);
    }
    out
}
