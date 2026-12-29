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

use crate::{Archive, Meta, TileId};

const IMMUTABLE: &str = "public, max-age=31536000, immutable";

use crate::hex;

/// The layout tiles that a reply is made from: an archive, or tiles that were built when they were
/// asked for.
pub trait Blobs {
    /// The metadata.
    fn meta(&self) -> &Meta;

    /// The compressed blob of `group` of tile `id` and the first 16 bytes of its `blake3` hash,
    /// or `None` when it is empty.
    fn blob(&self, id: TileId, group: u16) -> Option<(&[u8], [u8; 16])>;
}

impl Blobs for Archive {
    fn meta(&self) -> &Meta {
        self.meta()
    }

    fn blob(&self, id: TileId, group: u16) -> Option<(&[u8], [u8; 16])> {
        self.get(id, group).zip(self.hash(id, group))
    }
}

/// One tile that was built when it was asked for, with the metadata of its design.
#[cfg(feature = "build")]
pub struct OneTile<'a> {
    /// The metadata.
    pub meta: &'a Meta,
    /// The tile; every other tile is empty.
    pub tile: &'a crate::TileBlobs,
}

#[cfg(feature = "build")]
impl Blobs for OneTile<'_> {
    fn meta(&self) -> &Meta {
        self.meta
    }

    fn blob(&self, id: TileId, group: u16) -> Option<(&[u8], [u8; 16])> {
        let found = self.tile.blobs.iter().find(|b| b.0 == group)?;
        (self.tile.id == id).then_some((&found.1, found.2))
    }
}

/// The tile that an address asks for: the parts after the content id, with the group in front
/// for a single blob.
#[must_use]
pub fn address(rest: &[&str]) -> Option<TileId> {
    tile_xyz(rest).or_else(|| tile_id(rest).map(|t| t.1))
}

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
pub fn meta_reply(meta: &Meta) -> Response<Full<Bytes>> {
    let mut r = Response::new(Full::new(Bytes::from(meta.to_json())));
    r.headers_mut().insert(
        CONTENT_TYPE,
        hyper::header::HeaderValue::from_static("application/json"),
    );
    r
}

/// What a lazily built group answers for a tile.
pub enum Lazy {
    /// The group does not exist: 404.
    Unknown,
    /// The group has nothing in the tile: 204.
    Empty,
    /// The blob of the tile.
    Blob(Vec<u8>),
    /// The content is in use by another request: 503, ask again.
    Busy,
    /// The content could not be made: 500.
    Failed,
}

/// The reply to `GET /v1/t/{cid}/{group}/{z}/{x}/{y}`: 200 with the blob, 304 for a fresh `ETag`,
/// 204 for a blob the pyramid does not have (empty), 404 for another content id or a bad address.
/// `cid` is the content id of the request and `rest` the four address parts (group, z, x, y). `if_none_match` is the request header, if any.
#[must_use]
pub fn tile_reply(
    tiles: &impl Blobs,
    cid: &str,
    rest: &[&str],
    if_none_match: Option<&str>,
) -> Response<Full<Bytes>> {
    tile_reply_with(tiles, cid, rest, if_none_match, &|_, _| Lazy::Unknown)
}

/// [`tile_reply`] for a pyramid that also has groups built on request: a group that is not `p` or
/// a layer index (such as `ctree-<build>`) is given to `lazy` with the tile, and its answer is
/// served the same way: the blob hash is the `ETag`, the reply is cacheable, an empty tile is 204.
/// A group built on request is named by everything its content depends on, so a name never
/// stands for two contents.
#[must_use]
pub fn tile_reply_with(
    tiles: &impl Blobs,
    cid: &str,
    rest: &[&str],
    if_none_match: Option<&str>,
    lazy: &dyn Fn(&str, TileId) -> Lazy,
) -> Response<Full<Bytes>> {
    if !cid.eq_ignore_ascii_case(&hex(&tiles.meta().content_id)) {
        return reply(StatusCode::NOT_FOUND, "unknown content id\n");
    }
    if let [g, z, x, y] = rest
        && crate::parse_group(g).is_none()
    {
        let id = (|| {
            Some(TileId {
                z: z.parse().ok()?,
                x: x.parse().ok()?,
                y: y.parse().ok()?,
            })
        })();
        let Some(id) = id else {
            return reply(StatusCode::NOT_FOUND, "bad tile address\n");
        };
        // An address outside the pyramid is refused as the archive path does, before a group
        // that is made on request computes the bounds of a tile that is not there.
        if id.z > tiles.meta().world.zmax
            || id.x >= 1u32 << id.z.min(31)
            || id.y >= 1u32 << id.z.min(31)
        {
            return reply(StatusCode::NOT_FOUND, "bad tile address\n");
        }
        return match lazy(g, id) {
            Lazy::Unknown => reply(StatusCode::NOT_FOUND, "bad tile address\n"),
            Lazy::Empty => empty_reply(),
            Lazy::Busy => reply(StatusCode::SERVICE_UNAVAILABLE, "busy, ask again\n"),
            Lazy::Failed => reply(
                StatusCode::INTERNAL_SERVER_ERROR,
                "the tile could not be made\n",
            ),
            Lazy::Blob(b) => {
                let mut hash = [0u8; 16];
                hash.copy_from_slice(&blake3::hash(&b).as_bytes()[..16]);
                blob_reply(&b, &hash, if_none_match)
            }
        };
    }
    let Some((group, id)) = tile_id(rest) else {
        return reply(StatusCode::NOT_FOUND, "bad tile address\n");
    };
    let Some((bytes, hash)) = tiles.blob(id, group) else {
        // An empty tile is an answer of the pyramid (204), not a missing address (404), so a
        // client that asks an id the server no longer has can tell the two apart.
        return empty_reply();
    };
    blob_reply(bytes, &hash, if_none_match)
}

fn empty_reply() -> Response<Full<Bytes>> {
    let mut r = Response::new(Full::new(Bytes::new()));
    *r.status_mut() = StatusCode::NO_CONTENT;
    r.headers_mut().insert(
        CACHE_CONTROL,
        hyper::header::HeaderValue::from_static(IMMUTABLE),
    );
    r
}

fn blob_reply(bytes: &[u8], hash: &[u8; 16], if_none_match: Option<&str>) -> Response<Full<Bytes>> {
    let etag = format!("\"{}\"", hex(hash));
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
pub fn batch_parts(tiles: &impl Blobs, id: TileId, groups: &[u16]) -> (Vec<u8>, String) {
    let mut tag = blake3::Hasher::new();
    let mut body = Vec::new();
    for &g in groups {
        let blob = tiles.blob(id, g);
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
    tiles: &impl Blobs,
    cid: &str,
    rest: &[&str],
    groups: Option<&str>,
    if_none_match: Option<&str>,
) -> Response<Full<Bytes>> {
    if !cid.eq_ignore_ascii_case(&hex(&tiles.meta().content_id)) {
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
    let Some(groups) = crate::frames::parse_groups(list, &tiles.meta().groups) else {
        return reply(
            StatusCode::BAD_REQUEST,
            "g is a list of known groups, ascending, without repeats\n",
        );
    };
    let (body, etag) = batch_parts(tiles, id, &groups);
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
