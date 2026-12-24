//! The files of a static snapshot of a served design: which request is which file.
//!
//! The query routes of `siliconcraft serve` carry the content id in the path and their answers
//! never change, so a folder of files can stand in for the server. The exporter (`export.rs`)
//! writes the answers under the names this module gives, and the browser transport (`webnet.rs`)
//! asks for the same names. [`answer_file`] is the one function that maps a request to a file;
//! [`Index`] says which files exist, so a missing file is known without a request (a static host
//! may answer a missing file with a page and status 200).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::tiles::valid_cid;

/// The name of the index file of a snapshot.
pub const INDEX_FILE: &str = "index.json";

/// The version of the index; a snapshot of another version is refused.
pub const INDEX_VERSION: u32 = 1;

/// The file of tile `(z, x, y)` of the group `group` (`p` or a layer index).
#[must_use]
pub fn tile_file(group: &str, z: u8, x: u32, y: u32) -> String {
    format!("t/{group}/{z}/{x}/{y}")
}

/// A JSON value with its object keys in order, written without spaces: the one spelling of a
/// request body.
#[must_use]
pub fn canonical(v: &Value) -> String {
    fn sorted(v: &Value) -> Value {
        match v {
            Value::Object(m) => {
                let mut keys: Vec<&String> = m.keys().collect();
                keys.sort();
                let mut out = serde_json::Map::new();
                for k in keys {
                    out.insert(k.clone(), sorted(&m[k]));
                }
                Value::Object(out)
            }
            Value::Array(a) => Value::Array(a.iter().map(sorted).collect()),
            other => other.clone(),
        }
    }
    sorted(v).to_string()
}

/// FNV-1a over `bytes`, as 16 hex digits.
fn fnv(bytes: &[u8]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

/// The file that holds the answer to a request of the JSON client (every route but the tiles):
/// `a/<slug>.json`, with the hash of the query and the canonical body behind the slug when there
/// are any. The content id is not part of the name: a snapshot has one. `None` for a request
/// that cannot be a file (an unknown form of path).
#[must_use]
pub fn answer_file(method: &str, path: &str, body: Option<&Value>) -> Option<String> {
    let (path, query) = match path.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (path, None),
    };
    let rest = path.strip_prefix("/v1/")?;
    let mut parts = Vec::new();
    for (i, seg) in rest.split('/').enumerate() {
        if i == 0 && valid_cid(seg) {
            continue;
        }
        if seg.is_empty()
            || seg.starts_with('.')
            || !seg.bytes().all(|b| {
                b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
            })
        {
            return None;
        }
        parts.push(seg);
    }
    if parts.is_empty() || parts[0] == "t" {
        return None;
    }
    let slug = parts.join(".");
    if query.is_none() && body.is_none() {
        return Some(format!("a/{slug}.json"));
    }
    let mut key = format!("{method} {}", query.unwrap_or(""));
    if let Some(b) = body {
        key.push('\n');
        key.push_str(&canonical(b));
    }
    Some(format!("a/{slug}-{}.json", fnv(key.as_bytes())))
}

/// The answers a client has seen, by the file they belong in: what the export writes.
#[derive(Debug, Default)]
pub struct Recorder {
    inner: std::sync::Mutex<RecorderInner>,
}

#[derive(Debug, Default)]
struct RecorderInner {
    /// File name to the request that made it and its answer.
    files: BTreeMap<String, Noted>,
    /// Two different requests that got one name.
    clashes: Vec<String>,
}

/// A request of the JSON routes: method, path and body.
pub type Asked = (String, String, Option<Value>);

#[derive(Debug)]
struct Noted {
    asked: Asked,
    status: u16,
    bytes: Vec<u8>,
}

/// Whether an answer is only the state of a job that is still running: the reply of a command
/// that waits for the job (202), or the state route of the job.
fn still_running(status: u16, bytes: &[u8]) -> bool {
    status == 202
        || serde_json::from_slice::<Value>(bytes)
            .is_ok_and(|v| v["state"].as_str() == Some("running"))
}

impl Recorder {
    /// Keeps the answer to a request, when the request is one of the JSON routes. A command
    /// (`POST`) keeps its first answer, or the first after those that say its job still runs; a
    /// route of a state (`GET`) keeps its last.
    pub fn note(&self, method: &str, path: &str, body: Option<&Value>, status: u16, bytes: &[u8]) {
        let Some(name) = answer_file(method, path, body) else {
            return;
        };
        let asked = (method.to_owned(), path.to_owned(), body.cloned());
        let mut i = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match i.files.get(&name) {
            Some(first) if first.asked != asked => i.clashes.push(name),
            Some(first) if method == "POST" && !still_running(first.status, &first.bytes) => {}
            _ => {
                let bytes = bytes.to_vec();
                i.files.insert(
                    name,
                    Noted {
                        asked,
                        status,
                        bytes,
                    },
                );
            }
        }
    }

    /// The requests whose last answer says that a job is still running. In a snapshot nothing
    /// ever finishes, so such an answer is not saved: the export asks these again.
    #[must_use]
    pub fn running(&self) -> Vec<Asked> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .files
            .values()
            .filter(|n| still_running(n.status, &n.bytes))
            .map(|n| n.asked.clone())
            .collect()
    }

    /// The files noted so far: name, status and body, ascending by name.
    ///
    /// # Errors
    /// Two different requests got the same name.
    pub fn files(&self) -> Result<Vec<(String, u16, Vec<u8>)>, String> {
        let i = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(c) = i.clashes.first() {
            return Err(format!("two requests have the file name {c}"));
        }
        Ok(i.files
            .iter()
            .map(|(name, n)| (name.clone(), n.status, n.bytes.clone()))
            .collect())
    }
}

/// What a snapshot holds: the answers by file with their status, and the tiles that are not
/// empty. A tile that is in neither is empty (the server's 204).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Index {
    /// [`INDEX_VERSION`].
    pub version: u32,
    /// The content id of the snapshot.
    pub cid: String,
    /// The label of the design, for the title of the page.
    #[serde(default)]
    pub title: String,
    /// The answers: file name to the status the server gave.
    pub answers: BTreeMap<String, u16>,
    /// The tiles with content, by group name, then level: the `[x, y]` of each, ascending.
    pub tiles: BTreeMap<String, BTreeMap<u8, Vec<[u32; 2]>>>,
}

/// What an index says about a tile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TileState {
    /// The tile has a file.
    File,
    /// The server had no content there.
    Empty,
}

impl Index {
    /// An index with no files.
    #[must_use]
    pub fn new(cid: &str, title: &str) -> Index {
        Index {
            version: INDEX_VERSION,
            cid: cid.to_owned(),
            title: title.to_owned(),
            answers: BTreeMap::new(),
            tiles: BTreeMap::new(),
        }
    }

    /// Notes a tile with content. Call [`Index::finish`] when all are noted.
    pub fn add_tile(&mut self, group: &str, z: u8, x: u32, y: u32) {
        self.tiles
            .entry(group.to_owned())
            .or_default()
            .entry(z)
            .or_default()
            .push([x, y]);
    }

    /// Sorts the tiles so that [`Index::tile`] can search them.
    pub fn finish(&mut self) {
        for levels in self.tiles.values_mut() {
            for list in levels.values_mut() {
                list.sort_unstable();
                list.dedup();
            }
        }
    }

    /// Whether the tile has a file or is empty.
    #[must_use]
    pub fn tile(&self, group: &str, z: u8, x: u32, y: u32) -> TileState {
        let has = self
            .tiles
            .get(group)
            .and_then(|l| l.get(&z))
            .is_some_and(|list| list.binary_search(&[x, y]).is_ok());
        if has {
            TileState::File
        } else {
            TileState::Empty
        }
    }

    /// The status of the answer in `file`, if the snapshot has it.
    #[must_use]
    pub fn answer(&self, file: &str) -> Option<u16> {
        self.answers.get(file).copied()
    }

    /// Reads an index.
    ///
    /// # Errors
    /// The text is not an index of this version.
    pub fn parse(bytes: &[u8]) -> Result<Index, String> {
        let i: Index = serde_json::from_slice(bytes).map_err(|e| format!("the index: {e}"))?;
        if i.version != INDEX_VERSION {
            return Err(format!(
                "the index has version {}, this page reads version {INDEX_VERSION}",
                i.version
            ));
        }
        if !valid_cid(&i.cid) {
            return Err("the index has no content id".to_owned());
        }
        Ok(i)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const CID: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn routes_without_body_have_plain_names() {
        assert_eq!(
            answer_file("GET", "/v1/meta", None).as_deref(),
            Some("a/meta.json")
        );
        assert_eq!(
            answer_file("GET", "/v1/status", None).as_deref(),
            Some("a/status.json")
        );
        assert_eq!(
            answer_file("GET", &format!("/v1/{CID}/job/route/state"), None).as_deref(),
            Some("a/job.route.state.json")
        );
    }

    #[test]
    fn a_body_is_part_of_the_name_in_any_key_order() {
        let path = format!("/v1/{CID}/cmd/design.object");
        let a = answer_file(
            "POST",
            &path,
            Some(&json!({"id": 3, "kind": "net", "n": {"b": 1, "a": 2}})),
        );
        let b = answer_file(
            "POST",
            &path,
            Some(&json!({"n": {"a": 2, "b": 1}, "kind": "net", "id": 3})),
        );
        let c = answer_file(
            "POST",
            &path,
            Some(&json!({"id": 4, "kind": "net", "n": {"b": 1, "a": 2}})),
        );
        assert_eq!(a, b);
        assert_ne!(a, c);
        let a = a.unwrap();
        let hash = a
            .strip_prefix("a/cmd.design.object-")
            .and_then(|r| r.strip_suffix(".json"));
        assert_eq!(hash.map(str::len), Some(16), "{a}");
    }

    #[test]
    fn a_query_is_part_of_the_name() {
        let a = answer_file("GET", "/v1/status?after_epoch=1", None).unwrap();
        let b = answer_file("GET", "/v1/status?after_epoch=2", None).unwrap();
        assert_ne!(a, b);
        assert_ne!(a, "a/status.json");
    }

    #[test]
    fn the_content_id_is_not_in_the_name_and_other_paths_are_refused() {
        let with = answer_file("POST", &format!("/v1/{CID}/cmd/x"), Some(&json!({}))).unwrap();
        assert!(!with.contains(CID));
        for bad in [
            "/v2/meta",
            "/v1/",
            "/v1/../etc",
            "/v1/Meta",
            &format!("/v1/t/{CID}/p/0/0/0"),
        ] {
            assert_eq!(answer_file("GET", bad, None), None, "{bad}");
        }
    }

    #[test]
    fn the_method_is_part_of_the_hash() {
        let p = format!("/v1/{CID}/job/route/rerun");
        assert_ne!(
            answer_file("GET", &p, Some(&json!({}))),
            answer_file("POST", &p, Some(&json!({})))
        );
    }

    #[test]
    fn the_recorder_keeps_the_last_answer_and_reports_a_clash() {
        let r = Recorder::default();
        r.note("GET", "/v1/meta", None, 200, b"one");
        r.note("GET", "/v1/meta", None, 200, b"two");
        r.note("GET", "/v1/t/x/p/0/0/0", None, 200, b"tile");
        let files = r.files().unwrap();
        assert_eq!(
            files,
            vec![("a/meta.json".to_owned(), 200, b"two".to_vec())]
        );
        // A different request under a name that was taken is an error, not an overwrite.
        r.inner
            .lock()
            .unwrap()
            .files
            .get_mut("a/meta.json")
            .unwrap()
            .asked
            .0 = "other".into();
        r.note("GET", "/v1/meta", None, 200, b"three");
        assert!(r.files().unwrap_err().contains("a/meta.json"));
    }

    #[test]
    fn a_command_keeps_its_first_answer_and_a_state_its_last() {
        let r = Recorder::default();
        let cmd = format!("/v1/{CID}/cmd/view.colour");
        let body = json!({"since": 4});
        let state = format!("/v1/{CID}/job/timing/state");
        for n in [b"1", b"2"] {
            r.note("POST", &cmd, Some(&body), 200, n);
            r.note("GET", &state, None, 200, n);
        }
        let kept: Vec<_> = r.files().unwrap().into_iter().map(|f| f.2).collect();
        assert_eq!(kept, vec![b"1".to_vec(), b"2".to_vec()]);
    }

    #[test]
    fn an_answer_of_a_running_job_is_asked_again_until_the_job_has_ended() {
        let r = Recorder::default();
        let cmd = format!("/v1/{CID}/cmd/timing.summary");
        let state = format!("/v1/{CID}/job/timing/state");
        let body = json!({"n": 1});
        r.note("GET", "/v1/meta", None, 200, b"{}");
        r.note(
            "POST",
            &cmd,
            Some(&body),
            202,
            br#"{"state":{"state":"running"}}"#,
        );
        r.note("GET", &state, None, 200, br#"{"state":"running"}"#);
        assert_eq!(
            r.running(),
            vec![
                ("POST".to_owned(), cmd.clone(), Some(body.clone())),
                ("GET".to_owned(), state.clone(), None),
            ]
        );
        r.note(
            "POST",
            &cmd,
            Some(&body),
            409,
            br#"{"state":{"state":"unavailable"}}"#,
        );
        r.note("GET", &state, None, 200, br#"{"state":"unavailable"}"#);
        assert_eq!(r.running(), Vec::new());
    }

    #[test]
    fn the_index_tells_a_tile_from_an_empty_one() {
        let mut i = Index::new(CID, "t");
        i.add_tile("p", 2, 3, 1);
        i.add_tile("p", 2, 0, 0);
        i.finish();
        assert_eq!(i.tile("p", 2, 3, 1), TileState::File);
        assert_eq!(i.tile("p", 2, 0, 0), TileState::File);
        assert_eq!(i.tile("p", 2, 1, 1), TileState::Empty);
        assert_eq!(i.tile("5", 2, 3, 1), TileState::Empty);
        assert_eq!(tile_file("p", 2, 3, 1), "t/p/2/3/1");
    }

    #[test]
    fn an_index_round_trips_and_a_wrong_one_is_refused() {
        let mut i = Index::new(CID, "design");
        i.answers.insert("a/meta.json".into(), 200);
        i.add_tile("p", 0, 0, 0);
        i.finish();
        let bytes = serde_json::to_vec(&i).unwrap();
        assert_eq!(Index::parse(&bytes).unwrap(), i);
        let mut other = i.clone();
        other.version = 99;
        let e = Index::parse(&serde_json::to_vec(&other).unwrap()).unwrap_err();
        assert!(e.contains("version 99"), "{e}");
        let mut bad = i;
        bad.cid = "x".into();
        assert!(
            Index::parse(&serde_json::to_vec(&bad).unwrap())
                .unwrap_err()
                .contains("content id")
        );
    }
}
