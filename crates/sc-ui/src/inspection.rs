#[cfg(test)]
mod tests {
    use super::*;
    use sc_view::{ObjectId, ObjectKind, SessionId};
    fn key(epoch: u64) -> ViewKey {
        ViewKey {
            session: SessionId([3; 16]),
            design: 1,
            generation: 0,
            epoch,
            revision: 0,
        }
    }
    #[test]
    fn old_selection_and_page_replies_cannot_replace_newer_state() {
        let mut inspection = Inspection::default();
        let object = ObjectId {
            kind: ObjectKind::Instance,
            raw: 0,
        };
        inspection.select(
            key(1),
            vec![ObjectRef {
                key: key(1),
                object,
            }],
        );
        inspection.property_request = Some(RequestId(4));
        inspection.select(key(1), vec![]);
        assert!(!inspection.wants_property(RequestId(4), key(1), object));
        inspection.select(
            key(2),
            vec![ObjectRef {
                key: key(2),
                object,
            }],
        );
        inspection.property_request = Some(RequestId(7));
        assert!(!inspection.wants_property(RequestId(7), key(1), object));
        assert!(inspection.wants_property(RequestId(7), key(2), object));
    }
    #[test]
    fn selecting_real_net_requests_one_page_and_superseding_selection_clears_it() {
        let mut inspection = Inspection::default();
        let net = ObjectRef {
            key: key(1),
            object: ObjectId {
                kind: ObjectKind::Net,
                raw: 0,
            },
        };
        inspection.select(key(1), vec![net]);
        assert!(
            inspection.need_net,
            "net selection did not schedule connectivity"
        );
        inspection.net_request = Some(RequestId(9));
        inspection.net_cursor = Some(sc_view::request::Cursor("next".into()));
        inspection.select(
            key(1),
            vec![ObjectRef {
                key: key(1),
                object: ObjectId {
                    kind: ObjectKind::Pin,
                    raw: 3,
                },
            }],
        );
        assert!(!inspection.need_net);
        assert!(
            inspection.net_request.is_none(),
            "superseded net request can still promote"
        );
        assert!(
            inspection.net_cursor.is_none(),
            "new selection retained an old continuation"
        );
        assert!(inspection.net.is_none());
    }
    #[test]
    fn decoded_net_pages_reject_superseded_request_key_session_and_net() {
        let mut inspection = Inspection::default();
        let page = crate::session::test_support::net_page(key(1));
        let selected = ObjectRef {
            key: key(1),
            object: page.data.net,
        };
        inspection.select(key(1), vec![selected]);
        inspection.net_request = Some(RequestId(10));
        assert!(!inspection.accept_net(RequestId(9), page.clone()));
        let mut foreign = key(1);
        foreign.session = SessionId([4; 16]);
        assert!(!inspection.accept_net(
            RequestId(10),
            crate::session::test_support::net_page(foreign)
        ));
        assert!(!inspection.accept_net(
            RequestId(10),
            crate::session::test_support::net_page(key(2))
        ));
        inspection.selected[0].object.raw = 1;
        assert!(!inspection.accept_net(RequestId(10), page.clone()));
        inspection.selected[0] = selected;
        assert!(inspection.accept_net(RequestId(10), page));
        assert!(!inspection.accept_net(
            RequestId(10),
            crate::session::test_support::net_page(key(1))
        ));
        assert_eq!(
            inspection.net.as_ref().unwrap().data.omitted_endpoints,
            2047
        );
        inspection.next_net_page();
        assert!(
            inspection.net.is_none(),
            "continuation retained old charged page and overlay"
        );
        assert!(inspection.overlay().is_none());
        assert!(inspection.need_net);
        assert_eq!(inspection.net_cursor.as_ref().unwrap().0, "continuation");
        inspection.select(key(1), vec![]);
        assert!(!inspection.accept_net(
            RequestId(10),
            crate::session::test_support::net_page(key(1))
        ));
    }
    #[test]
    fn endpoint_selection_clears_connections_and_keeps_only_actual_selected_geometry() {
        let mut inspection = Inspection::default();
        let page = crate::session::test_support::net_page(key(1));
        inspection.select(
            key(1),
            vec![ObjectRef {
                key: key(1),
                object: page.data.net,
            }],
        );
        inspection.net_request = Some(RequestId(9));
        assert!(inspection.accept_net(RequestId(9), page));
        let endpoint = ObjectRef {
            key: key(1),
            object: ObjectId {
                kind: ObjectKind::Pin,
                raw: 3,
            },
        };
        inspection.select(key(1), vec![endpoint]);
        assert!(inspection.net.is_none());
        assert!(
            matches!(inspection.overlay(),Some(sc_render::InspectionOverlay::Endpoint {object,..}) if object==endpoint)
        );
        assert_eq!(inspection.full_bounds, Some([10, 20, 30, 40]));
        inspection.select(
            key(2),
            vec![ObjectRef {
                key: key(2),
                ..endpoint
            }],
        );
        assert!(inspection.endpoint.is_none());
        assert!(inspection.overlay().is_none());
        assert!(inspection.full_bounds.is_none());
    }
    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "one decoded source fixture proves property precedence, explicit unavailability and full selection identity"
    )]
    fn properties_geometry_is_exactly_scoped_authoritative_and_single_selection_only() {
        use sc_view::{
            LeaseId,
            client::{ResponseDecoder, ViewReply},
            frame::{Frame, FrameKind, encode_frame},
            limits::Limits,
            request::{PropertiesQuery, Request, SearchQuery},
            response::{GeometryUnavailable, ObjectPath, SelectionObject},
        };
        let object = ObjectId {
            kind: ObjectKind::Instance,
            raw: 0,
        };
        let selected = ObjectRef {
            key: key(1),
            object,
        };
        let decode = |request, key, data| {
            let limits = Limits::default();
            let mut decoder = ResponseDecoder::new(limits.clone()).unwrap();
            decoder.expect(RequestId(4), &request).unwrap();
            decoder.feed(&encode_frame(&Frame { kind: FrameKind::Json, request_id: 4, payload: serde_json::to_vec(&serde_json::json!({"jsonrpc":"2.0","id":"4","result":{"key":key,"data":data,"truncated":false,"next":null}})).unwrap() }, &limits).unwrap()).unwrap().pop().unwrap().1.unwrap()
        };
        let row = SelectionObject {
            object,
            name: "row".into(),
            bit: None,
            path: ObjectPath::Unavailable {
                reason: sc_view::response::PathUnavailable::NoTop,
            },
            geometry: ObjectGeometry::Available {
                bounds: [1, 2, 3, 4],
            },
        };
        let ViewReply::Search(rows) = decode(
            Request::SearchQuery(SearchQuery {
                lease: LeaseId(1),
                key: key(1),
                text: String::new(),
                limit: 1,
                cursor: None,
            }),
            key(1),
            serde_json::to_value(vec![row]).unwrap(),
        ) else {
            panic!("expected rows");
        };
        let property = |key, object, geometry| {
            let ViewReply::Properties(page) = decode(
                Request::PropertiesQuery(PropertiesQuery {
                    lease: LeaseId(1),
                    key,
                    object,
                    limit: 1,
                    cursor: None,
                }),
                key,
                serde_json::to_value(PropertyPage {
                    object,
                    geometry,
                    properties: vec![],
                })
                .unwrap(),
            ) else {
                panic!("expected properties");
            };
            page
        };
        let mut inspection = Inspection {
            rows: Some(rows),
            ..Inspection::default()
        };
        inspection.select(key(1), vec![selected]);
        assert_eq!(inspection.full_bounds, Some([1, 2, 3, 4]));
        inspection.properties = Some(property(
            key(1),
            object,
            ObjectGeometry::Available {
                bounds: [-50, 20, 90, 70],
            },
        ));
        inspection.refresh_bounds();
        assert_eq!(inspection.full_bounds, Some([-50, 20, 90, 70]));
        for reason in [
            GeometryUnavailable::Unplaced,
            GeometryUnavailable::MissingMaster,
            GeometryUnavailable::AggregateUnavailable,
        ] {
            inspection.properties = Some(property(
                key(1),
                object,
                ObjectGeometry::Unavailable { reason },
            ));
            inspection.refresh_bounds();
            assert_eq!(
                inspection.selected_geometry(),
                Some(ObjectGeometry::Unavailable { reason })
            );
            assert_eq!(
                inspection.full_bounds, None,
                "unavailable properties fell through to an old row"
            );
        }
        let mut foreign_session = key(1);
        foreign_session.session = SessionId([9; 16]);
        for (wrong_key, wrong_object) in [
            (key(2), object),
            (foreign_session, object),
            (key(1), ObjectId { raw: 1, ..object }),
            (
                key(1),
                ObjectId {
                    kind: ObjectKind::Pin,
                    ..object
                },
            ),
        ] {
            inspection.properties = Some(property(
                wrong_key,
                wrong_object,
                ObjectGeometry::Available {
                    bounds: [100, 200, 300, 400],
                },
            ));
            inspection.refresh_bounds();
            assert_eq!(
                inspection.full_bounds,
                Some([1, 2, 3, 4]),
                "foreign property page changed fit"
            );
        }
        inspection.select(
            key(1),
            vec![
                selected,
                ObjectRef {
                    object: ObjectId { raw: 1, ..object },
                    ..selected
                },
            ],
        );
        assert_eq!(inspection.full_bounds, None);
        assert_eq!(inspection.selected_geometry(), None);
        inspection.select(key(1), vec![]);
        assert_eq!(inspection.full_bounds, None);
        assert_eq!(inspection.selected_geometry(), None);
    }
}
use sc_view::{
    ObjectId, ObjectRef, RequestId, ViewKey,
    cache::ReplyHandle,
    response::{
        EndpointGeometry, NetPage, ObjectGeometry, PropertyPage, QueryResult, SelectionObject,
    },
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Browse {
    Hierarchy(Option<ObjectId>),
    Search(String),
}

/// One source selection and one bounded page. Strings and rows borrow charged replies.
pub struct Inspection {
    pub selected: Vec<ObjectRef>,
    pub properties: Option<ReplyHandle<QueryResult<PropertyPage>>>,
    pub rows: Option<ReplyHandle<QueryResult<Vec<SelectionObject>>>>,
    pub property_request: Option<RequestId>,
    pub rows_request: Option<RequestId>,
    pub need_properties: bool,
    pub need_rows: bool,
    pub browse: Browse,
    pub filter: String,
    pub full_bounds: Option<[i32; 4]>,
    pub error: Option<String>,
    pub cursor: Option<sc_view::request::Cursor>,
    pub property_cursor: Option<sc_view::request::Cursor>,
    pub net: Option<ReplyHandle<QueryResult<NetPage>>>,
    pub net_request: Option<RequestId>,
    pub net_cursor: Option<sc_view::request::Cursor>,
    pub need_net: bool,
    pub endpoint: Option<(ObjectRef, EndpointGeometry)>,
}
impl Default for Inspection {
    fn default() -> Self {
        Self {
            selected: vec![],
            properties: None,
            rows: None,
            property_request: None,
            rows_request: None,
            need_properties: false,
            need_rows: true,
            browse: Browse::Hierarchy(None),
            filter: String::new(),
            full_bounds: None,
            error: None,
            cursor: None,
            property_cursor: None,
            net: None,
            net_request: None,
            net_cursor: None,
            need_net: false,
            endpoint: None,
        }
    }
}
impl Inspection {
    pub fn select(&mut self, key: ViewKey, objects: Vec<ObjectRef>) {
        let endpoint = (objects.len() == 1)
            .then(|| objects[0])
            .and_then(|selected| {
                self.net
                    .as_ref()
                    .filter(|page| page.key == selected.key)
                    .and_then(|page| {
                        page.data
                            .endpoints
                            .iter()
                            .find(|endpoint| endpoint.object == selected.object)
                    })
                    .map(|endpoint| (selected, endpoint.geometry))
                    .or_else(|| self.endpoint.filter(|(object, _)| *object == selected))
            });
        self.selected = objects.into_iter().filter(|o| o.key == key).collect();
        self.selected.sort();
        self.selected.dedup();
        self.properties = None;
        self.property_request = None;
        self.property_cursor = None;
        self.error = None;
        self.need_properties = self
            .selected
            .first()
            .is_some_and(|object| object.object.kind == sc_view::ObjectKind::Instance);
        self.net = None;
        self.net_request = None;
        self.net_cursor = None;
        self.need_net =
            self.selected.len() == 1 && self.selected[0].object.kind == sc_view::ObjectKind::Net;
        self.endpoint = endpoint.filter(|(object, _)| self.selected == [*object]);
        self.refresh_bounds();
    }
    pub fn wants_net(&self, request: RequestId, key: ViewKey, net: ObjectId) -> bool {
        self.net_request == Some(request) && self.selected == [ObjectRef { key, object: net }]
    }
    pub fn accept_net(
        &mut self,
        request: RequestId,
        page: ReplyHandle<QueryResult<NetPage>>,
    ) -> bool {
        if !self.wants_net(request, page.key, page.data.net) {
            return false;
        }
        self.net_request = None;
        self.net = Some(page);
        true
    }
    /// Drop the previous charged page and its overlay before requesting a continuation.
    pub fn next_net_page(&mut self) {
        if let Some(next) = self.net.as_ref().and_then(|page| page.next.clone()) {
            self.net_cursor = Some(next);
            self.net = None;
            self.net_request = None;
            self.need_net = true;
        }
    }
    pub fn overlay(&self) -> Option<sc_render::InspectionOverlay<'_>> {
        if let Some(page) = &self.net
            && self.selected
                == [ObjectRef {
                    key: page.key,
                    object: page.data.net,
                }]
        {
            return Some(sc_render::InspectionOverlay::Net {
                key: page.key,
                page: &page.data,
            });
        }
        self.endpoint
            .map(|(object, geometry)| sc_render::InspectionOverlay::Endpoint { object, geometry })
    }
    pub fn wants_property(&self, request: RequestId, key: ViewKey, object: ObjectId) -> bool {
        self.property_request == Some(request)
            && self.selected.first() == Some(&ObjectRef { key, object })
    }
    pub fn refresh_bounds(&mut self) {
        if self.selected.len() != 1 {
            self.full_bounds = None;
            return;
        }
        self.full_bounds = self
            .endpoint
            .filter(|(object, _)| self.selected == [*object])
            .and_then(|(_, geometry)| match geometry {
                EndpointGeometry::Available { bounds, .. } => Some(bounds),
                EndpointGeometry::Unavailable { .. } => None,
            })
            .or_else(|| match self.selected_geometry() {
                Some(ObjectGeometry::Available { bounds }) => Some(bounds),
                Some(ObjectGeometry::Unavailable { .. }) | None => None,
            });
    }
    /// Exact full geometry from the currently selected scoped source response.
    pub fn selected_geometry(&self) -> Option<ObjectGeometry> {
        let [selected] = self.selected.as_slice() else {
            return None;
        };
        if selected.object.kind == sc_view::ObjectKind::Instance
            && let Some(page) = self
                .properties
                .as_ref()
                .filter(|page| page.key == selected.key && page.data.object == selected.object)
        {
            // Explicit unavailability is authoritative, including over an older row.
            return Some(page.data.geometry);
        }
        self.rows
            .as_ref()
            .filter(|rows| rows.key == selected.key)?
            .data
            .iter()
            .find(|row| row.object == selected.object)
            .map(|row| row.geometry)
    }
    pub fn browse(&mut self, browse: Browse) {
        self.browse = browse;
        self.cursor = None;
        self.rows = None;
        self.rows_request = None;
        self.need_rows = true;
        self.error = None;
    }
}
