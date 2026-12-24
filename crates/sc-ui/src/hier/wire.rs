//! What the hierarchy browser reads from `design.object`, `design.find`, `view.colour`,
//! `view.select` and `timing.slack`, and how it asks. Every ask names the content id; an answer for
//! another one is dropped by the model. The browser holds no logic of the hierarchy: the tree, the
//! sums, the order, the filter and the colours are the answers of the server.

use serde::Deserialize;
use serde_json::{Value, json};

use crate::client::{Api, Fail};

/// Rows of a page of children or matches.
pub const PAGE: u32 = 50;

/// The order of the children.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sort {
    /// By instance name.
    Name,
    /// By area, the largest first.
    #[default]
    Area,
}

impl Sort {
    /// The name in the parameters.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Sort::Name => "name",
            Sort::Area => "area",
        }
    }
}

/// A node of the hierarchy: the fields of a `hier_node` the browser shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Node {
    /// The number of the node.
    pub id: u32,
    /// The instance name (the module name for the top).
    pub name: String,
    /// The module.
    pub module: String,
    /// The path of instance names from the top, empty for the top.
    pub path: String,
    /// The level: 0 for the top.
    pub depth: u32,
    /// The parent, none for the top.
    pub parent: Option<u32>,
    /// The nodes directly below.
    pub children: u32,
    /// The cells of the subtree.
    pub cells: u64,
    /// The macros of the subtree.
    pub macros: u64,
    /// The area in square microns.
    pub area: f64,
    /// The share of the design in percent.
    pub share: f64,
    /// The area of the state cells, of the buffers and of the other cells.
    pub by_function: [f64; 3],
    /// The box of the placed cells in DBU.
    pub bbox: Option<[i32; 4]>,
    /// The utilisation of the box in percent.
    pub utilisation: Option<f64>,
    /// The levels of the whole hierarchy.
    pub levels: u32,
    /// The area-weighted centre of the placed cells in DBU.
    pub centre: Option<[i32; 2]>,
    /// With a filter: the matches the parent has beyond the ones shown (on the last shown).
    pub more: Option<u32>,
    /// With a filter: the characters of the instance name and of the module that matched (indices
    /// in characters, from the server).
    pub hits: [Vec<u32>; 2],
}

fn field<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v["fields"]
        .as_array()?
        .iter()
        .find(|f| f["name"] == k)
        .and_then(|f| f["value"].as_str())
}

fn positions(v: &Value) -> Vec<u32> {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|p| p.as_u64().and_then(|p| u32::try_from(p).ok()))
                .collect()
        })
        .unwrap_or_default()
}

/// A node from an item of `design.find`, an entry of a page or the answer of `design.object`.
#[must_use]
pub fn node_of(v: &Value) -> Node {
    let int = |k: &str| field(v, k).and_then(|x| x.parse::<u64>().ok()).unwrap_or(0);
    let num = |k: &str| {
        field(v, k)
            .and_then(|x| x.parse::<f64>().ok())
            .unwrap_or(0.0)
    };
    let bbox = field(v, "bbox").map(|t| {
        let mut r = [0i32; 4];
        for (o, x) in r.iter_mut().zip(t.split(' ')) {
            *o = x.parse().unwrap_or(0);
        }
        r
    });
    let s = |k: &str| field(v, k).unwrap_or_default().to_owned();
    Node {
        id: u32::try_from(v["id"].as_u64().unwrap_or(0)).unwrap_or(0),
        name: s("name"),
        module: s("module"),
        path: s("path"),
        depth: u32::try_from(int("depth")).unwrap_or(0),
        parent: field(v, "parent").and_then(|x| x.parse().ok()),
        children: u32::try_from(int("children")).unwrap_or(0),
        cells: int("cells"),
        macros: int("macros"),
        area: num("area"),
        share: num("share"),
        by_function: [num("area_seq"), num("area_buf"), num("area_comb")],
        bbox,
        utilisation: field(v, "utilisation").and_then(|x| x.parse().ok()),
        levels: u32::try_from(int("levels")).unwrap_or(0),
        centre: field(v, "centre").and_then(|t| {
            let mut it = t.split(' ').map(|x| x.parse::<i32>().ok());
            Some([it.next()??, it.next()??])
        }),
        more: field(v, "more").and_then(|x| x.parse().ok()),
        hits: [
            positions(&v["positions"]),
            positions(&v["module_positions"]),
        ],
    }
}

/// The fields of a node the browser asks for in a page.
pub const FIELDS: [&str; 15] = [
    "name", "module", "path", "depth", "parent", "children", "cells", "macros", "area", "share",
    "bbox", "levels", "matched", "more", "centre",
];

/// A coloured node of the state.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct ColourRow {
    /// The node.
    pub node: u32,
    /// The instance name.
    pub name: String,
    /// The path from the top.
    pub path: String,
    /// The hue, 0 to 11.
    pub slot: u8,
    /// The colour is hidden.
    pub hidden: bool,
    /// The cells of the subtree.
    pub cells: u64,
    /// The share of the design in percent.
    #[serde(default)]
    pub share: f64,
    /// The box of the cells in DBU.
    #[serde(default)]
    pub bbox: Option<[i32; 4]>,
    /// The area-weighted centre of the cells in DBU.
    #[serde(default)]
    pub centre: Option<[i32; 2]>,
}

/// The state of the colours and the selection (`view.colour`, `view.select`).
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct ColourWire {
    /// The version: it grows with every change.
    pub version: u64,
    /// The digest, the name of the tile group `hier-<digest>`.
    pub digest: String,
    /// The coloured nodes in tree order.
    pub colours: Vec<ColourRow>,
    /// The selected nodes.
    pub selection: Vec<u32>,
    /// The state is the one of the version the poll named: nothing else is in the answer.
    #[serde(default)]
    pub unchanged: bool,
    /// How many nodes are coloured (the rows are at most 500).
    #[serde(default)]
    pub colours_total: u32,
    /// The cells no colour reaches.
    #[serde(default)]
    pub uncoloured_cells: u64,
    /// The share of the area the cells of the top itself hold, in percent.
    #[serde(default)]
    pub own_share: f64,
    /// The cells of the selected hierarchies, a nested one counted once.
    #[serde(default)]
    pub selected_cells: u64,
    /// How many coloured nodes are shown (not hidden).
    #[serde(default)]
    pub visible_total: u32,
    /// The hues in use, ascending.
    #[serde(default)]
    pub used: Vec<u8>,
    /// The level every coloured node is at, when they are all at one.
    #[serde(default)]
    pub depth: Option<u32>,
    /// The last row when more follow: the `after` of the next page.
    #[serde(default)]
    pub next: Option<u32>,
    /// The colours of the nodes asked with `nodes`.
    #[serde(default)]
    pub shown: Vec<ShownWire>,
}

/// The colour a node shows, as the server gives it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct ShownWire {
    /// The node.
    pub node: u32,
    /// The hue, none when no colour reaches it or that colour is hidden.
    pub slot: Option<u8>,
    /// The node the colour is set on.
    pub from: Option<u32>,
}

/// The most nodes one ask of shown colours covers (the server's bound): the size of a block.
pub const SHOWN_MAX: u32 = 200;

/// The first node of the block of shown colours that holds `node`.
#[must_use]
pub fn block_of(node: u32) -> u32 {
    node - node % SHOWN_MAX
}

/// The parameters of the ask of the shown colours of the block at `from` for `version`.
#[must_use]
pub fn shown_params(from: u32, version: u64) -> Value {
    json!({"shown_from": from, "since": version, "limit": 1})
}

/// The parameters of the poll of the colours: the version the window has. One function for the
/// window and the export, so the request of a state is written once.
#[must_use]
pub fn poll_params(version: u64) -> Value {
    json!({"since": version})
}

/// The check of one kind of the endpoints of a subtree.
#[derive(Clone, Copy, Debug, Default, PartialEq, Deserialize)]
pub struct Check {
    /// Endpoints with a slack.
    pub timed: u64,
    /// Endpoints with a negative slack.
    pub failing: u64,
    /// The worst slack in ps.
    pub worst: Option<f64>,
}

/// The timing of a subtree (`timing.slack` with `scope`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Deserialize)]
pub struct Slack {
    /// The node.
    pub node: u32,
    /// Setup.
    pub setup: Check,
    /// Hold.
    pub hold: Check,
}

/// What the nodes of a cell are asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// A click: select its cluster, or with `true` add it to the selection.
    Pick(bool),
    /// The pointer is over the cell: the tip.
    Hover,
}

/// An instance or a net found by name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Hit {
    /// `instance` or `net`.
    pub kind: String,
    /// The full name.
    pub name: String,
    /// The typed reference.
    pub reference: String,
}

/// A request.
#[derive(Clone, Debug, PartialEq)]
pub enum Ask {
    /// The top node.
    Top { cid: String },
    /// A page of children.
    Children {
        cid: String,
        node: u32,
        sort: Sort,
        after: u64,
    },
    /// A page of matches of a pattern (fuzzy, the one matcher of names), with their ancestors.
    Find {
        cid: String,
        pat: String,
        after: Option<String>,
    },
    /// The next matches of one parent, after the last one the window has.
    FindUnder {
        cid: String,
        pat: String,
        parent: u32,
        after: Option<String>,
    },
    /// The number of matches.
    Count { cid: String, pat: String },
    /// Instances and nets whose name has the characters typed.
    Search { cid: String, text: String },
    /// `view.colour` with `params`.
    Colour { cid: String, params: Value },
    /// `view.select` with `params`.
    Select { cid: String, params: Value },
    /// The colours the nodes of the block that starts at node `from` show (`view.colour` with
    /// `shown_from`), for the state of `version`. The blocks are fixed ([`block_of`]) and the
    /// request holds the version, so it is the same request for the same state whatever rows are
    /// on screen.
    Shown {
        cid: String,
        from: u32,
        version: u64,
    },
    /// The page of coloured rows after the node `after` (`view.colour` with `after`).
    ColourPage { cid: String, after: u32 },
    /// A node in full with the path to it.
    Object { cid: String, node: u32 },
    /// The timing of a subtree.
    Slack { cid: String, node: u32 },
    /// The nodes from the top to the scope of the cell in instance row `row`.
    Owner { cid: String, row: u32, why: Why },
}

impl Ask {
    /// The content id.
    #[must_use]
    pub fn cid(&self) -> &str {
        match self {
            Ask::Top { cid }
            | Ask::Children { cid, .. }
            | Ask::Find { cid, .. }
            | Ask::FindUnder { cid, .. }
            | Ask::Search { cid, .. }
            | Ask::Count { cid, .. }
            | Ask::Colour { cid, .. }
            | Ask::Select { cid, .. }
            | Ask::Shown { cid, .. }
            | Ask::ColourPage { cid, .. }
            | Ask::Object { cid, .. }
            | Ask::Slack { cid, .. }
            | Ask::Owner { cid, .. } => cid,
        }
    }
}

/// What came back.
#[derive(Clone, Debug, PartialEq)]
pub enum Reply {
    /// The top node.
    Top(Box<Node>),
    /// A page of children and the cursor of the next.
    Children(Vec<Node>, Option<u64>),
    /// A page of matches (a node and whether it matches itself) and the cursor of the next.
    Found(Vec<(Node, bool)>, Option<String>),
    /// A number of matches.
    Count(u64),
    /// Objects found by name.
    Hits(Vec<Hit>),
    /// The colours and the selection.
    Colour(ColourWire),
    /// A node and the path to it.
    Object(Box<Node>, Vec<Node>),
    /// The timing of a subtree.
    Slack(Slack),
    /// The timer is not ready (`not run` when it never ran).
    NoTiming,
    /// The job behind the request is still being built: ask again.
    Pending,
    /// The nodes from the top to a scope.
    Chain(Vec<Node>),
    /// The server cannot be reached.
    Down(String),
    /// The request failed.
    Failed(String),
}

/// A request and its answer.
#[derive(Clone, Debug)]
pub struct Answer {
    /// The request.
    pub ask: Ask,
    /// The answer.
    pub reply: Reply,
}

fn cmd(api: &Api, cid: &str, name: &str, params: &Value, f: impl FnOnce(&Value) -> Reply) -> Reply {
    cmd_with(api, cid, name, params, None, f)
}

/// [`cmd`] where a `409` is the answer `conflict` (the timer of a view that cannot run).
fn cmd_with(
    api: &Api,
    cid: &str,
    name: &str,
    params: &Value,
    conflict: Option<Reply>,
    f: impl FnOnce(&Value) -> Reply,
) -> Reply {
    let path = format!("/v1/{cid}/cmd/{name}");
    match api.call_raw("POST", &path, Some(params)) {
        Ok((200, body)) => match serde_json::from_slice::<Value>(&body) {
            Ok(v) => f(&v),
            Err(e) => Reply::Failed(format!("{path}: {e}")),
        },
        Ok((202, _)) => Reply::Pending,
        Ok((409, _)) if conflict.is_some() => conflict.unwrap_or(Reply::NoTiming),
        Ok((status, body)) => match crate::client::http_fail(status, &body) {
            Fail::Disconnected(m) => Reply::Down(m),
            other => Reply::Failed(other.to_string()),
        },
        Err(Fail::Disconnected(m)) => Reply::Down(m),
        Err(e) => Reply::Failed(e.to_string()),
    }
}

fn items(v: &Value) -> Vec<Value> {
    v.as_array().cloned().unwrap_or_default()
}

/// Answers one request; blocking.
#[must_use]
#[allow(clippy::too_many_lines, reason = "one arm per kind of request")]
pub fn serve(api: &Api, ask: Ask) -> Answer {
    let reply = match &ask {
        Ask::Top { cid } => cmd(api, cid, "design.object", &json!({"ref": "hier:0"}), |v| {
            Reply::Top(Box::new(node_of(v)))
        }),
        Ask::Children {
            cid,
            node,
            sort,
            after,
        } => cmd(
            api,
            cid,
            "design.object",
            &json!({"ref": format!("hier:{node}"), "include": "children", "sort": sort.name(),
                    "after": after, "limit": PAGE}),
            |v| {
                Reply::Children(
                    items(&v["children"]["items"]).iter().map(node_of).collect(),
                    v["children"]["next"].as_u64(),
                )
            },
        ),
        Ask::Find { cid, pat, after } => {
            let mut p = json!({"kind": "hier_node", "name": pat, "match": "fuzzy", "limit": PAGE,
                               "fields": FIELDS});
            if let Some(a) = after {
                p["after"] = json!(a);
            }
            cmd(api, cid, "design.find", &p, |v| {
                Reply::Found(
                    items(&v["items"])
                        .iter()
                        .map(|i| (node_of(i), field(i, "matched") != Some("false")))
                        .collect(),
                    v["next"].as_str().map(str::to_owned),
                )
            })
        }
        Ask::Count { cid, pat } => cmd(
            api,
            cid,
            "design.find",
            &json!({"kind": "hier_node", "name": pat, "match": "fuzzy", "count": true}),
            |v| Reply::Count(v["count"].as_u64().unwrap_or(0)),
        ),
        Ask::Colour { cid, params } => cmd(api, cid, "view.colour", params, colour_reply),
        Ask::Select { cid, params } => cmd(api, cid, "view.select", params, colour_reply),
        // One row is enough: the answer is read for `shown`.
        Ask::Shown { cid, from, version } => cmd(
            api,
            cid,
            "view.colour",
            &shown_params(*from, *version),
            colour_reply,
        ),
        Ask::ColourPage { cid, after } => cmd(
            api,
            cid,
            "view.colour",
            &json!({"after": after, "limit": PAGE}),
            colour_reply,
        ),
        Ask::Object { cid, node } => cmd(
            api,
            cid,
            "design.object",
            &json!({"ref": format!("hier:{node}"), "include": "path"}),
            |v| {
                Reply::Object(
                    Box::new(node_of(v)),
                    items(&v["path"]).iter().map(node_of).collect(),
                )
            },
        ),
        Ask::Slack { cid, node } => cmd_with(
            api,
            cid,
            "timing.slack",
            &json!({"scope": format!("hier:{node}")}),
            Some(Reply::NoTiming),
            |v| match serde_json::from_value::<Slack>(v["scope"].clone()) {
                Ok(s) => Reply::Slack(s),
                Err(e) => Reply::Failed(format!("timing.slack: {e}")),
            },
        ),
        Ask::Owner { cid, row, .. } => cmd(
            api,
            cid,
            "design.find",
            &json!({"kind": "hier_node", "owner": format!("row:{row}"), "fields": FIELDS}),
            |v| Reply::Chain(items(&v["items"]).iter().map(node_of).collect()),
        ),
        Ask::FindUnder {
            cid,
            pat,
            parent,
            after,
        } => {
            let mut p = json!({"kind": "hier_node", "name": pat, "match": "fuzzy",
                               "under": format!("hier:{parent}"), "limit": PAGE, "fields": FIELDS});
            if let Some(a) = after {
                p["after"] = json!(a);
            }
            cmd(api, cid, "design.find", &p, |v| {
                Reply::Found(
                    items(&v["items"])
                        .iter()
                        .map(|i| (node_of(i), true))
                        .collect(),
                    v["next"].as_str().map(str::to_owned),
                )
            })
        }
        Ask::Search { cid, text } => cmd(
            api,
            cid,
            "design.find",
            &json!({"kind": ["instance", "net"], "name": text, "match": "fuzzy", "limit": 12}),
            |v| {
                Reply::Hits(
                    items(&v["items"])
                        .iter()
                        .map(|i| Hit {
                            kind: i["kind"].as_str().unwrap_or_default().to_owned(),
                            name: i["name"].as_str().unwrap_or_default().to_owned(),
                            reference: i["ref"].as_str().unwrap_or_default().to_owned(),
                        })
                        .collect(),
                )
            },
        ),
    };
    Answer { ask, reply }
}

fn colour_reply(v: &Value) -> Reply {
    match serde_json::from_value::<ColourWire>(v.clone()) {
        Ok(c) => Reply::Colour(c),
        Err(e) => Reply::Failed(format!("view.colour: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_node_reads_its_fields() {
        let v = json!({"id": 7, "fields": [
            {"name": "name", "value": "i_div"}, {"name": "module", "value": "serdiv"},
            {"name": "path", "value": "ex_stage_i/i_mult/i_div"}, {"name": "depth", "value": "3"},
            {"name": "parent", "value": "5"}, {"name": "children", "value": "0"},
            {"name": "cells", "value": "10508"}, {"name": "macros", "value": "0"},
            {"name": "area", "value": "72800.5"}, {"name": "share", "value": "1.5"},
            {"name": "area_seq", "value": "22568"}, {"name": "area_buf", "value": "8008"},
            {"name": "area_comb", "value": "42224"}, {"name": "bbox", "value": "1 2 30 40"},
            {"name": "utilisation", "value": "87.3"}, {"name": "levels", "value": "7"}]});
        let n = node_of(&v);
        assert_eq!(
            (
                n.id,
                n.name.as_str(),
                n.module.as_str(),
                n.depth,
                n.parent,
                n.cells
            ),
            (7, "i_div", "serdiv", 3, Some(5), 10_508)
        );
        assert_eq!(n.by_function, [22_568.0, 8008.0, 42_224.0]);
        assert_eq!(n.bbox, Some([1, 2, 30, 40]));
        assert_eq!(n.utilisation, Some(87.3));
        assert_eq!(n.levels, 7);
        let top = node_of(&json!({"id": 0, "fields": [{"name": "name", "value": "top"}]}));
        assert_eq!((top.parent, top.bbox, top.utilisation), (None, None, None));
    }

    #[test]
    fn the_colour_state_reads_the_answer_of_the_command() {
        let v = json!({"content_id": "x", "version": 3, "digest": "ab12", "hues": 12,
            "colours": [{"node": 4, "name": "ex", "path": "ex", "slot": 5, "hidden": false,
                         "cells": 9, "share": 23.6, "bbox": [0, 0, 5, 5]},
                        {"node": 6, "name": "id", "path": "id", "slot": 1, "hidden": true, "cells": 2}],
            "selection": [4]});
        let Reply::Colour(c) = colour_reply(&v) else {
            panic!("no colour")
        };
        assert_eq!(
            (c.version, c.digest.as_str(), c.selection.as_slice()),
            (3, "ab12", &[4][..])
        );
        assert_eq!(c.colours[0].bbox, Some([0, 0, 5, 5]));
        assert!(c.colours[1].hidden && c.colours[1].bbox.is_none());
    }
}
