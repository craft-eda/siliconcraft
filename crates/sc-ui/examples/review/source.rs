//! Native inspection expectations derived independently from a real checkpoint.
use sc_view::{
    ObjectId, ObjectRef, ViewKey,
    request::LayerKind,
    response::{Property, PropertyPage},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

fn require(condition: bool, message: &str) -> Result<(), String> {
    if condition {
        Ok(())
    } else {
        Err(format!("Source expectation failed: {message}"))
    }
}
pub(super) fn verify_properties(
    expected: &PropertyPage,
    actual: &PropertyPage,
) -> Result<(), String> {
    require(
        expected.object == actual.object,
        &format!(
            "object expected {:?}, actual {:?}",
            expected.object, actual.object
        ),
    )?;
    require(
        expected.properties == actual.properties && expected.geometry == actual.geometry,
        &format!(
            "source properties expected {}, actual {}; geometry expected {:?}, actual {:?}",
            json!(expected.properties),
            json!(actual.properties),
            expected.geometry,
            actual.geometry
        ),
    )
}
fn verify_checkpoint(path: &Path, expected: &str) -> Result<(), String> {
    use std::fmt::Write as _;
    use std::io::Read as _;
    let mut input = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut hash = Sha256::new();
    let mut bytes = [0; 8192];
    loop {
        let count = input.read(&mut bytes).map_err(|e| e.to_string())?;
        if count == 0 {
            break;
        }
        hash.update(&bytes[..count]);
    }
    let mut actual = String::with_capacity(64);
    for byte in hash.finalize() {
        write!(&mut actual, "{byte:02x}").map_err(|e| e.to_string())?;
    }
    require(
        expected == actual,
        &format!("checkpoint SHA-256 expected {expected}, actual {actual}"),
    )
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Expected {
    schema: u32,
    checkpoint: PathBuf,
    sha256: String,
    source_hash: String,
    top: Option<String>,
    die: Option<[i32; 4]>,
    selected: Vec<Selected>,
    net: Option<Net>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selected {
    page: PropertyPage,
    bounds: Option<[i32; 4]>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Net {
    object: ObjectId,
    name: String,
    endpoints: Vec<Endpoint>,
    total_endpoints: u64,
}
#[derive(Deserialize, PartialEq, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Endpoint {
    object: ObjectId,
    owner: ObjectId,
    net: ObjectId,
    name: String,
    bit: Option<i32>,
}
pub struct SourceProbe {
    expected: Expected,
    phase: u8,
    index: usize,
    key: Option<ViewKey>,
    selected: Vec<Value>,
    net_page: Option<Value>,
    seen: BTreeSet<ObjectId>,
}
impl SourceProbe {
    pub fn into_click(
        self,
        mode: super::click::ClickMode,
    ) -> Result<super::click::ClickProbe, String> {
        let selected = self
            .expected
            .selected
            .iter()
            .find(|s| s.bounds.is_some())
            .ok_or("Click fixture has no placed instance")?;
        let probe = super::click::ClickProbe::new(
            selected.page.clone(),
            selected
                .bounds
                .ok_or("Click fixture has no supplied bounds")?,
            self.expected.die.ok_or("Click source die unavailable")?,
            json!({"mode":"checkpoint-expectations","checkpoint":self.expected.checkpoint,"sha256":self.expected.sha256,"source_hash":self.expected.source_hash,"top":self.expected.top}),
        );
        if mode == super::click::ClickMode::Zoom {
            let second = self
                .expected
                .selected
                .iter()
                .filter(|s| s.bounds.is_some())
                .nth(1)
                .ok_or("Click zoom requires two independently expected placed cells")?;
            probe.with_second(
                second.page.clone(),
                second
                    .bounds
                    .ok_or("Second source cell bounds unavailable")?,
            )
        } else {
            Ok(probe)
        }
    }
    pub fn load(path: &Path, checkpoint: &Path) -> Result<Self, String> {
        use std::io::Read as _;
        let mut bytes = Vec::new();
        std::fs::File::open(path)
            .map_err(|e| e.to_string())?
            .take(262_145)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        require(
            bytes.len() <= 262_144,
            "native source expectations exceed 256 KiB",
        )?;
        let expected: Expected = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        require(expected.schema == 1, "source expectation schema must be 1")?;
        require(
            (1..=3).contains(&expected.selected.len()),
            "source expectations require one to three selected instances",
        )?;
        require(
            expected
                .checkpoint
                .canonicalize()
                .map_err(|e| e.to_string())?
                == checkpoint.canonicalize().map_err(|e| e.to_string())?,
            "expectations name another checkpoint path",
        )?;
        verify_checkpoint(checkpoint, &expected.sha256)?;
        require(
            expected.selected.iter().any(|s| s.bounds.is_some()),
            "native selected-outline acceptance is unavailable without a placed physical instance",
        )?;
        for selected in &expected.selected {
            require(
                selected.page.object.kind == sc_view::ObjectKind::Instance
                    && (1..=5).contains(&selected.page.properties.len()),
                "source expectations require an instance with at most five properties",
            )?;
        }
        if let Some(net) = &expected.net {
            require(
                net.endpoints.len() <= 256,
                "native source net expectations exceed one 256-endpoint page",
            )?;
            require(
                net.endpoints.len() as u64 == net.total_endpoints.min(256),
                "source net expectation page must cover min(total_endpoints,256)",
            )?;
        }
        Ok(Self {
            expected,
            phase: 0,
            index: 0,
            key: None,
            selected: Vec::new(),
            net_page: None,
            seen: BTreeSet::new(),
        })
    }
    fn begin_instance(&mut self, session: &mut sc_ui::Session) -> Result<(), String> {
        let name = self.expected.selected[self.index]
            .page
            .properties
            .iter()
            .find_map(|p| {
                if let Property::Name(name) = p {
                    Some(name.clone())
                } else {
                    None
                }
            })
            .ok_or("source instance name unavailable")?;
        session.browse(sc_ui::Browse::Search(name));
        self.phase = 1;
        Ok(())
    }
    fn search(session: &mut sc_ui::Session, object: ObjectId) -> Result<bool, String> {
        let Some(rows) = &session.inspection.rows else {
            return Ok(false);
        };
        if let Some(row) = rows.data.iter().find(|row| row.object == object) {
            let reference = ObjectRef {
                key: rows.key,
                object: row.object,
            };
            session.select(vec![reference]);
            return Ok(true);
        }
        if let Some(cursor) = rows.next.clone() {
            session.inspection.cursor = Some(cursor);
            session.inspection.rows = None;
            session.inspection.need_rows = true;
            return Ok(false);
        }
        Err(format!("source search omitted {object:?}"))
    }
    #[allow(
        clippy::too_many_lines,
        clippy::float_cmp,
        reason = "one ordered native acceptance sequence compares exactly representable integer DBU and retains one bounded net page"
    )]
    pub fn poll(&mut self, app: &mut sc_ui::Workstation) -> Result<Option<Value>, String> {
        if let Some(error) = app.local_error() {
            return Err(error.to_owned());
        }
        let Some(session) = app.local_for_review() else {
            return Ok(None);
        };
        if session.disconnected {
            return Err(session.status.clone());
        }
        if !session.ready() {
            return Ok(None);
        }
        if let Some(error) = &session.inspection.error {
            return Err(error.clone());
        }
        if !session.review_view_settled() {
            return Ok(None);
        }
        let key = super::coverage::key(session).ok_or("source cover unavailable")?;
        if let Some(expected) = self.key {
            require(key == expected, "native source view identity changed")?;
        } else {
            self.key = Some(key);
        }
        match self.phase {
            0 => {
                let die = session.die.ok_or("source die unavailable")?;
                let expected = self
                    .expected
                    .die
                    .ok_or("checkpoint die is unavailable")?
                    .map(f64::from);
                require(
                    [die.x, die.y, die.x + die.width, die.y + die.height] == expected,
                    "native die differs from checkpoint",
                )?;
                self.begin_instance(session)?;
            }
            1 => {
                if Self::search(session, self.expected.selected[self.index].page.object)? {
                    self.phase = 2;
                }
            }
            2 => {
                let Some(page) = &session.inspection.properties else {
                    return Ok(None);
                };
                require(page.key == key, "property key differs from native scene")?;
                verify_properties(&self.expected.selected[self.index].page, &page.data)?;
                require(
                    page.next.is_none() && !page.truncated,
                    "native property page is incomplete",
                )?;
                let bounds = self.expected.selected[self.index].bounds;
                require(
                    session.inspection.full_bounds == bounds,
                    "native selected bounds differ from checkpoint",
                )?;
                require(
                    session.inspection.selected
                        == [ObjectRef {
                            key,
                            object: page.data.object,
                        }],
                    "native selection differs from property identity",
                )?;
                self.selected.push(json!({"selection":session.inspection.selected,"properties":&**page,"bounds":bounds}));
                self.index += 1;
                if self.index < self.expected.selected.len() {
                    self.begin_instance(session)?;
                } else if let Some(net) = &self.expected.net {
                    session.browse(sc_ui::Browse::Search(net.name.clone()));
                    self.phase = 3;
                } else {
                    self.restore(session);
                }
            }
            3 => {
                if Self::search(
                    session,
                    self.expected
                        .net
                        .as_ref()
                        .ok_or("source net missing")?
                        .object,
                )? {
                    self.phase = 4;
                }
            }
            4 => {
                let Some(page) = &session.inspection.net else {
                    return Ok(None);
                };
                let net = self.expected.net.as_ref().ok_or("source net missing")?;
                require(
                    page.key == key && page.data.net == net.object,
                    "native net key or object differs from checkpoint",
                )?;
                require(
                    page.data.total_endpoints == net.total_endpoints,
                    "native net endpoint count differs from checkpoint",
                )?;
                for actual in &page.data.endpoints {
                    let actual = Endpoint {
                        object: actual.object,
                        owner: actual.owner,
                        net: actual.net,
                        name: actual.name.clone(),
                        bit: actual.bit,
                    };
                    let expected = net
                        .endpoints
                        .iter()
                        .find(|endpoint| endpoint.object == actual.object)
                        .ok_or("native net endpoint absent from checkpoint")?;
                    require(
                        *expected == actual,
                        "native net endpoint identity or properties differ from checkpoint",
                    )?;
                    require(
                        self.seen.insert(actual.object),
                        "native net repeated endpoint across pages",
                    )?;
                }
                require(
                    self.seen.len() == net.endpoints.len(),
                    "native net omitted expected first-page endpoints",
                )?;
                require(
                    page.data.omitted_endpoints == net.total_endpoints - self.seen.len() as u64,
                    "native net omission count differs from source total",
                )?;
                self.net_page = Some(
                    json!({"page":&**page,"scope":{"endpoint_limit":256,"complete":net.total_endpoints<=256,"reason":"native acceptance verifies the first bounded page; independent xtask inspection checks every endpoint"}}),
                );
                self.restore(session);
            }
            5 => {
                if Self::search(session, self.expected.selected[self.index].page.object)? {
                    self.phase = 6;
                }
            }
            6 => {
                let Some(page) = &session.inspection.properties else {
                    return Ok(None);
                };
                verify_properties(&self.expected.selected[self.index].page, &page.data)?;
                require(
                    page.key == key,
                    "restored property key differs from native scene",
                )?;
                let bounds = self.expected.selected[self.index]
                    .bounds
                    .ok_or("placed source selection unavailable")?;
                let records = super::coverage::records(session);
                require(
                    records.iter().any(|r| {
                        r.layer == LayerKind::Instances
                            && r.object == Some(page.data.object)
                            && r.coordinates == bounds
                    }),
                    "native exact tile omits checkpoint-selected instance",
                )?;
                return Ok(Some(
                    json!({"mode":"checkpoint-expectations","checkpoint":self.expected.checkpoint,"sha256":self.expected.sha256,"source_hash":self.expected.source_hash,"top":self.expected.top,"key":key,"selected":self.selected,"net":self.net_page,"verified":["checkpoint SHA-256","source name/master/location/orientation/status","source bounds","search/selection/properties identity","bounded net endpoint identities"]}),
                ));
            }
            _ => return Err("invalid source acceptance phase".into()),
        }
        Ok(None)
    }
    fn restore(&mut self, session: &mut sc_ui::Session) {
        self.index = self
            .expected
            .selected
            .iter()
            .position(|s| s.bounds.is_some())
            .unwrap_or(0);
        if let Some([x, y, right, top]) = self.expected.selected[self.index]
            .bounds
            .map(|bounds| bounds.map(f64::from))
        {
            session.fit_target = Some(sc_render::Rect {
                x,
                y,
                width: right - x,
                height: top - y,
            });
            session.fit_pending = true;
        }
        if let Some(name) = self.expected.selected[self.index]
            .page
            .properties
            .iter()
            .find_map(|p| {
                if let Property::Name(name) = p {
                    Some(name.clone())
                } else {
                    None
                }
            })
        {
            session.browse(sc_ui::Browse::Search(name));
        }
        self.phase = 5;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_view::{ObjectKind, response::Property};
    #[test]
    fn source_properties_reject_name_and_object_mismatches() {
        let expected = PropertyPage {
            object: ObjectId {
                kind: ObjectKind::Instance,
                raw: 4,
            },
            properties: vec![Property::Name("source".into())],
            geometry: sc_view::response::ObjectGeometry::Available {
                bounds: [0, 0, 10, 10],
            },
        };
        verify_properties(&expected, &expected).unwrap();
        let mut wrong = expected.clone();
        wrong.properties[0] = Property::Name("wrong".into());
        let error = verify_properties(&expected, &wrong).unwrap_err();
        assert!(error.contains("source properties"));
        assert!(error.contains("source"));
        assert!(error.contains("wrong"));
        wrong = expected.clone();
        wrong.geometry = sc_view::response::ObjectGeometry::Available {
            bounds: [0, 0, 11, 10],
        };
        assert!(
            verify_properties(&expected, &wrong)
                .unwrap_err()
                .contains("source properties")
        );
        wrong = expected.clone();
        wrong.object.raw = 5;
        assert!(
            verify_properties(&expected, &wrong)
                .unwrap_err()
                .contains("object")
        );
    }
    #[test]
    fn source_checkpoint_rejects_a_different_digest() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("source.sckpt");
        std::fs::write(&path, b"source").unwrap();
        let error = verify_checkpoint(&path, &"0".repeat(64)).unwrap_err();
        assert!(error.contains("checkpoint SHA-256"));
        assert!(error.contains(&"0".repeat(64)));
    }
    fn click_source(raws: &[u32]) -> SourceProbe {
        SourceProbe {
            expected: Expected {
                schema: 1,
                checkpoint: "input.sckpt".into(),
                sha256: "hash".into(),
                source_hash: "source".into(),
                top: Some("top".into()),
                die: Some([0, 0, 1000, 1000]),
                selected: raws
                    .iter()
                    .map(|raw| Selected {
                        page: PropertyPage {
                            object: ObjectId {
                                kind: ObjectKind::Instance,
                                raw: *raw,
                            },
                            properties: vec![Property::Name(format!("independent{raw}"))],
                            geometry: sc_view::response::ObjectGeometry::Available {
                                bounds: [10, 10, 90, 90],
                            },
                        },
                        bounds: Some([10, 10, 90, 90]),
                    })
                    .collect(),
                net: None,
            },
            phase: 0,
            index: 0,
            key: None,
            selected: vec![],
            net_page: None,
            seen: BTreeSet::new(),
        }
    }
    #[test]
    fn click_zoom_transfers_exactly_two_existing_independent_cells() {
        use super::super::click::ClickMode;
        let probe = click_source(&[0, 7009, 9999])
            .into_click(ClickMode::Zoom)
            .unwrap();
        let evidence = probe.failure_metadata();
        let cells = evidence["source"]["independent_cells"].as_array().unwrap();
        assert_eq!(cells.len(), 2);
        assert_eq!(cells[0]["object"]["raw"], 0);
        assert_eq!(cells[1]["object"]["raw"], 7009);
        assert!(click_source(&[0]).into_click(ClickMode::CloseUp).is_ok());
        assert!(
            click_source(&[0])
                .into_click(ClickMode::Zoom)
                .err()
                .unwrap()
                .contains("two independently expected")
        );
        assert!(
            click_source(&[0, 0])
                .into_click(ClickMode::Zoom)
                .err()
                .unwrap()
                .contains("distinct independent identities")
        );
    }
}
