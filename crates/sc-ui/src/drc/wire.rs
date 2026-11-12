//! What the DRC panel reads from `route.check`, `design.find` and `design.object`, and how it
//! asks. Every ask names the content id, and every ask about markers the scope and the build of
//! the check (the job state says which); an answer for another one is dropped by the model.

use serde::Deserialize;
use serde_json::{Value, json};

use crate::client::{Api, Fail};
use crate::timing::wire::StateWire;

/// The scope of a check, as the Scope control of the panel names it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Scope {
    /// Regular wiring.
    Routed,
    /// Regular and special wiring.
    Wiring,
    /// Every shape.
    #[default]
    All,
}

impl Scope {
    /// Every scope, in the order of the control.
    pub const ALL: [Scope; 3] = [Scope::Routed, Scope::Wiring, Scope::All];

    /// The name in the parameters.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Scope::Routed => "routed",
            Scope::Wiring => "wiring",
            Scope::All => "all",
        }
    }

    /// The label of the control.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Scope::Routed => "Routed",
            Scope::Wiring => "Wiring",
            Scope::All => "All",
        }
    }

    /// The index in the control.
    #[must_use]
    pub fn index(self) -> usize {
        Scope::ALL.iter().position(|s| *s == self).unwrap_or(2)
    }

    /// The key of its job.
    #[must_use]
    pub fn job(self) -> String {
        format!("drc:{}", self.name())
    }
}

/// The violations of one rule kind, from `route.check`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct RuleCount {
    /// The diagnostic code.
    pub code: String,
    /// The short name, as filters take it.
    pub rule: String,
    /// The name a viewer shows.
    #[serde(default)]
    pub title: String,
    /// The violations.
    pub count: u64,
}

/// The violations on one layer, from `route.check`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct LayerCount {
    /// The layer.
    pub layer: String,
    /// `routing`, `cut` or another kind.
    pub kind: String,
    /// The violations.
    pub count: u64,
}

/// The output of `route.check`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct CheckOut {
    /// The violations.
    pub violations: u64,
    /// The rule kinds with violations, in code order.
    pub rules: Vec<RuleCount>,
    /// The layers with violations, in library order.
    #[serde(default)]
    pub layers: Vec<LayerCount>,
}

/// A row of the marker list: what `design.find` gives with the fields of the list.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Row {
    /// The marker number.
    pub id: u32,
    /// The rule kind by its short name (its hue and the filters).
    pub rule: String,
    /// The rule kind as a viewer names it.
    pub title: String,
    /// The layer.
    pub layer: String,
    /// The rectangle in DBU.
    pub rect: [i32; 4],
    /// The owners, in the order of the check.
    pub owners: Vec<Owner>,
}

/// An owner of a marker, from `design.object`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Owner {
    /// `net`, `instance` or another kind.
    pub kind: String,
    /// The reference of a net or an instance.
    #[serde(rename = "ref")]
    pub reference: Option<String>,
    /// The full name.
    pub name: String,
}

/// A marker in full, from `design.object`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Marker {
    /// The marker number.
    pub id: u32,
    /// The rule kind by its short name.
    pub rule: String,
    /// The rule kind as a viewer names it.
    pub title: String,
    /// The layer.
    pub layer: String,
    /// The rectangle in DBU.
    pub rect: [i32; 4],
    /// What was measured: `spacing`, `diagonal`, `width`, `area`, or none.
    pub measure: Option<String>,
    /// The value the rule requires, DBU (DBU squared for an area).
    pub required: Option<i64>,
    /// The value found (DBU, DBU squared for an area); for a diagonal, the two distances.
    pub value: Option<i64>,
    /// The distances of a diagonal.
    pub dxy: Option<(i64, i64)>,
    /// The owners.
    pub owners: Vec<Owner>,
}

/// A net or an instance a fuzzy search found for the owner filter.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Hit {
    /// `net` or `instance`.
    pub kind: String,
    /// The reference.
    pub reference: String,
    /// The full name.
    pub name: String,
}

/// The filters of the list.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Filter {
    /// A rule kind, by its short name.
    pub rule: Option<String>,
    /// A layer.
    pub layer: Option<String>,
    /// A net or an instance: its reference.
    pub owner: Option<String>,
    /// A box in DBU.
    pub within: Option<[i32; 4]>,
}

impl Filter {
    /// The parameters of `design.find` for these filters.
    fn params(&self, scope: Scope) -> Value {
        let mut p = json!({"kind": "marker", "under": scope.job()});
        if let Some(r) = &self.rule {
            p["rule"] = json!(r);
        }
        if let Some(l) = &self.layer {
            p["layer"] = json!(l);
        }
        if let Some(o) = &self.owner {
            p["owner"] = json!(o);
        }
        if let Some(b) = self.within {
            p["within"] = json!(b);
        }
        p
    }
}

/// A request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ask {
    /// The state of the job of a scope.
    State { cid: String, scope: Scope },
    /// `route.check` of a scope: starts the job, or gives the counts once it is ready.
    Check { cid: String, scope: Scope },
    /// A new run of the job of a scope.
    Rerun { cid: String, scope: Scope },
    /// A cancel of the job of a scope.
    Cancel { cid: String, scope: Scope },
    /// A page of the list.
    Page {
        cid: String,
        scope: Scope,
        build: u64,
        filter: Filter,
        after: Option<String>,
    },
    /// The number of markers of a filter (after a marker, with `after`).
    Count {
        cid: String,
        scope: Scope,
        build: u64,
        filter: Filter,
        after: Option<String>,
    },
    /// The markers in the view (of the rule kinds that are on): with no cursor their number and
    /// the first page, else the page after the cursor, in the order of a box (by bin, then by
    /// marker).
    InView {
        cid: String,
        scope: Scope,
        build: u64,
        within: [i32; 4],
        rules: Vec<String>,
        after: Option<u32>,
    },
    /// One marker in full.
    Object {
        cid: String,
        scope: Scope,
        build: u64,
        id: u32,
    },
    /// Nets and instances whose name has the characters typed.
    Suggest { cid: String, text: String },
}

impl Ask {
    /// The content id.
    #[must_use]
    pub fn cid(&self) -> &str {
        match self {
            Ask::State { cid, .. }
            | Ask::Check { cid, .. }
            | Ask::Rerun { cid, .. }
            | Ask::Cancel { cid, .. }
            | Ask::Page { cid, .. }
            | Ask::Count { cid, .. }
            | Ask::InView { cid, .. }
            | Ask::Object { cid, .. }
            | Ask::Suggest { cid, .. } => cid,
        }
    }
}

/// What came back.
#[derive(Clone, Debug, PartialEq)]
pub enum Reply {
    /// The state of a job.
    State(StateWire),
    /// The counts of a check.
    Check(CheckOut),
    /// A page of rows and the cursor of the next.
    Page(Vec<Row>, Option<String>),
    /// A number of markers.
    Count(u64),
    /// The markers in a box: their number (on the first page), a page of them, and whether
    /// another page follows.
    InView(Option<u64>, Vec<u32>, bool),
    /// A marker.
    Object(Box<Marker>),
    /// Owners to pick.
    Hits(Vec<Hit>),
    /// The check is not ready (its state).
    Pending(StateWire),
    /// The server is busy: ask again later.
    Busy,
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

/// The rows of a page.
pub const PAGE: u32 = 50;
/// The markers in the view the HUD steps through.
pub const IN_VIEW: u32 = 200;
/// Owners offered for the characters typed.
pub const HITS: u32 = 8;

fn reply_of_fail(e: &Fail) -> Reply {
    match e {
        Fail::Http { status: 429, .. } => Reply::Busy,
        Fail::Disconnected(m) => Reply::Down(m.clone()),
        other => Reply::Failed(other.to_string()),
    }
}

/// The value of field `k` of an item or an object.
fn field<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v["fields"]
        .as_array()?
        .iter()
        .find(|f| f["name"] == k)
        .and_then(|f| f["value"].as_str())
}

fn rect_of(text: &str) -> [i32; 4] {
    let mut r = [0i32; 4];
    for (o, x) in r.iter_mut().zip(text.split(' ')) {
        *o = x.parse().unwrap_or(0);
    }
    r
}

/// A row of the list from an item of `design.find`.
#[must_use]
pub fn row_of(v: &Value) -> Row {
    Row {
        id: v["id"]
            .as_u64()
            .and_then(|x| u32::try_from(x).ok())
            .unwrap_or(0),
        rule: field(v, "rule").unwrap_or_default().to_owned(),
        title: field(v, "title").unwrap_or_default().to_owned(),
        layer: field(v, "layer").unwrap_or_default().to_owned(),
        rect: rect_of(field(v, "rect").unwrap_or_default()),
        owners: serde_json::from_value(v["owners"].clone()).unwrap_or_default(),
    }
}

/// A marker from the answer of `design.object`.
#[must_use]
pub fn marker_of(v: &Value) -> Marker {
    let int = |k: &str| field(v, k).and_then(|x| x.parse::<i64>().ok());
    Marker {
        id: v["id"]
            .as_u64()
            .and_then(|x| u32::try_from(x).ok())
            .unwrap_or(0),
        rule: field(v, "rule").unwrap_or_default().to_owned(),
        title: field(v, "title").unwrap_or_default().to_owned(),
        layer: field(v, "layer").unwrap_or_default().to_owned(),
        rect: rect_of(field(v, "rect").unwrap_or_default()),
        measure: field(v, "measure").map(str::to_owned),
        required: int("required"),
        value: int("value"),
        dxy: int("dx").zip(int("dy")),
        owners: serde_json::from_value(v["owners"].clone()).unwrap_or_default(),
    }
}

/// `POST cmd/{name}`: 200 the output, 202 or 409 with a state, 409 with an error for markers of a
/// check that is not ready.
fn cmd(api: &Api, cid: &str, name: &str, params: &Value, f: impl FnOnce(Value) -> Reply) -> Reply {
    let path = format!("/v1/{cid}/cmd/{name}");
    match api.call_raw("POST", &path, Some(params)) {
        Ok((200, body)) => match serde_json::from_slice::<Value>(&body) {
            Ok(v) => f(v),
            Err(e) => Reply::Failed(format!("{path}: {e}")),
        },
        Ok((202 | 409, body)) => {
            let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            if v["state"].is_object() {
                Reply::Pending(crate::timing::wire::state_of(&v["state"]))
            } else {
                Reply::Pending(StateWire {
                    state: "not_run".into(),
                    ..StateWire::default()
                })
            }
        }
        Ok((status, body)) => reply_of_fail(&crate::client::http_fail(status, &body)),
        Err(e) => reply_of_fail(&e),
    }
}

/// Answers one request; blocking.
#[must_use]
#[allow(clippy::too_many_lines, reason = "one arm per kind of request")]
pub fn serve(api: &Api, ask: Ask) -> Answer {
    let reply = match &ask {
        Ask::State { cid, scope } => match api.job_state(cid, &scope.job()) {
            Ok(s) => Reply::State(s),
            Err(e) => reply_of_fail(&e),
        },
        Ask::Rerun { cid, scope } | Ask::Cancel { cid, scope } => {
            let action = if matches!(ask, Ask::Rerun { .. }) {
                "rerun"
            } else {
                "cancel"
            };
            match api.job_post(cid, &scope.job(), action) {
                Ok(s) => Reply::State(s),
                Err(e) => reply_of_fail(&e),
            }
        }
        Ask::Check { cid, scope } => cmd(
            api,
            cid,
            "route.check",
            &json!({"scope": scope.name(), "require": "report"}),
            |v| match serde_json::from_value::<CheckOut>(v) {
                Ok(c) => Reply::Check(c),
                Err(e) => Reply::Failed(e.to_string()),
            },
        ),
        Ask::Page {
            cid,
            scope,
            filter,
            after,
            ..
        } => {
            let mut p = filter.params(*scope);
            p["limit"] = json!(PAGE);
            p["fields"] = json!(["rule", "title", "layer", "rect", "owners"]);
            if let Some(a) = after {
                p["after"] = json!(a);
            }
            cmd(api, cid, "design.find", &p, |v| {
                let rows = v["items"]
                    .as_array()
                    .map(|a| a.iter().map(row_of).collect());
                Reply::Page(
                    rows.unwrap_or_default(),
                    v["next"].as_str().map(str::to_owned),
                )
            })
        }
        Ask::Count {
            cid,
            scope,
            filter,
            after,
            ..
        } => {
            let mut p = filter.params(*scope);
            p["count"] = json!(true);
            if let Some(a) = after {
                p["after"] = json!(a);
            }
            cmd(api, cid, "design.find", &p, |v| {
                Reply::Count(v["count"].as_u64().unwrap_or(0))
            })
        }
        Ask::InView {
            cid,
            scope,
            within,
            rules,
            after,
            ..
        } => {
            let mut base = json!({"kind": "marker", "under": scope.job(), "within": within});
            if !rules.is_empty() {
                base["rule"] = json!(rules);
            }
            let page = |n: Option<u64>| {
                let mut p = base.clone();
                p["limit"] = json!(IN_VIEW);
                if let Some(a) = after {
                    p["after"] = json!(format!("marker:{}/{a}", scope.name()));
                }
                cmd(api, cid, "design.find", &p, |v| {
                    let ids = v["items"]
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .filter_map(|x| x["id"].as_u64())
                                .filter_map(|x| u32::try_from(x).ok())
                                .collect()
                        })
                        .unwrap_or_default();
                    Reply::InView(n, ids, v["next"].is_string())
                })
            };
            if after.is_some() {
                page(None)
            } else {
                let mut count = base.clone();
                count["count"] = json!(true);
                match cmd(api, cid, "design.find", &count, |v| {
                    Reply::Count(v["count"].as_u64().unwrap_or(0))
                }) {
                    Reply::Count(n) => page(Some(n)),
                    other => other,
                }
            }
        }
        Ask::Object { cid, scope, id, .. } => cmd(
            api,
            cid,
            "design.object",
            &json!({"ref": format!("marker:{}/{id}", scope.name())}),
            |v| Reply::Object(Box::new(marker_of(&v))),
        ),
        Ask::Suggest { cid, text } => cmd(
            api,
            cid,
            "design.find",
            &json!({"kind": ["net", "instance"], "name": text, "match": "fuzzy", "limit": HITS}),
            |v| {
                Reply::Hits(
                    v["items"]
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .map(|x| Hit {
                                    kind: x["kind"].as_str().unwrap_or_default().to_owned(),
                                    reference: x["ref"].as_str().unwrap_or_default().to_owned(),
                                    name: x["name"].as_str().unwrap_or_default().to_owned(),
                                })
                                .collect()
                        })
                        .unwrap_or_default(),
                )
            },
        ),
    };
    Answer { ask, reply }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_and_a_marker_read_their_fields() {
        let item = json!({"kind": "marker", "id": 17, "ref": "marker:all/17", "fields": [
            {"name": "rule", "value": "metal_spacing"}, {"name": "title", "value": "MetalSpacing"},
            {"name": "layer", "value": "met2"},
            {"name": "rect", "value": "1284215 902180 1284355 902910"}],
            "owners": [{"kind": "net", "ref": "net:a/alu_result[17]", "name": "a/alu_result[17]"},
                       {"kind": "net", "ref": "net:n_19402", "name": "n_19402"}]});
        let row = row_of(&item);
        assert_eq!(
            (
                row.id,
                row.rule.as_str(),
                row.title.as_str(),
                row.layer.as_str(),
                row.rect
            ),
            (
                17,
                "metal_spacing",
                "MetalSpacing",
                "met2",
                [1_284_215, 902_180, 1_284_355, 902_910]
            )
        );
        let names: Vec<&str> = row.owners.iter().map(|o| o.name.as_str()).collect();
        assert_eq!(names, ["a/alu_result[17]", "n_19402"]);
        let obj = json!({"kind": "marker", "id": 3, "fields": [
            {"name": "rule", "value": "MetalSpacing"}, {"name": "layer", "value": "met2"},
            {"name": "rect", "value": "0 0 140 730"}, {"name": "measure", "value": "spacing"},
            {"name": "required", "value": "140"}, {"name": "value", "value": "118"}],
            "owners": [{"kind": "net", "ref": "net:a", "name": "a"}, {"kind": "supply", "ref": null, "name": "(unconnected power pins)"}]});
        let m = marker_of(&obj);
        assert_eq!(
            (m.measure.as_deref(), m.required, m.value, m.dxy),
            (Some("spacing"), Some(140), Some(118), None)
        );
        assert_eq!(m.owners.len(), 2);
        assert_eq!(m.owners[1].reference, None);
        let diag = json!({"id": 1, "fields": [{"name": "measure", "value": "diagonal"},
            {"name": "required", "value": "100"}, {"name": "dx", "value": "50"}, {"name": "dy", "value": "40"}]});
        assert_eq!(marker_of(&diag).dxy, Some((50, 40)));
    }

    #[test]
    fn the_filters_are_the_parameters_of_the_engine() {
        let f = Filter {
            rule: Some("metal_spacing".into()),
            layer: Some("met2".into()),
            owner: Some("net:a".into()),
            within: Some([1, 2, 3, 4]),
        };
        assert_eq!(
            f.params(Scope::Routed),
            json!({"kind": "marker", "under": "drc:routed", "rule": "metal_spacing",
                   "layer": "met2", "owner": "net:a", "within": [1, 2, 3, 4]})
        );
        assert_eq!(
            Filter::default().params(Scope::All),
            json!({"kind": "marker", "under": "drc:all"})
        );
    }
}
