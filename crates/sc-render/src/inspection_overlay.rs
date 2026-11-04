//! Borrowed bounded inspection geometry. The owner retains the charged net page.
use crate::{
    Rect, SceneVisibility,
    scene::{record_bounds, segment_distance, segment_intersects},
};
use sc_view::{
    ObjectId, ObjectRef, ViewKey,
    request::LayerKind,
    response::{EndpointGeometry, NetPage},
    tile::{RecordValue, TileRecord},
};

#[derive(Clone, Copy)]
pub enum InspectionOverlay<'a> {
    Net {
        key: ViewKey,
        page: &'a NetPage,
    },
    Endpoint {
        object: ObjectRef,
        geometry: EndpointGeometry,
    },
}
impl InspectionOverlay<'_> {
    #[must_use]
    pub const fn key(&self) -> ViewKey {
        match self {
            Self::Net { key, .. } => *key,
            Self::Endpoint { object, .. } => object.key,
        }
    }
    #[must_use]
    pub fn pick(
        &self,
        point: [f64; 2],
        tolerance: f64,
        visible: &SceneVisibility,
    ) -> Option<ObjectRef> {
        if !point.iter().all(|n| n.is_finite()) || !tolerance.is_finite() || tolerance < 0.0 {
            return None;
        }
        self.records().rev().find_map(|(record, source)| {
            if !self.visible(&record, source, visible) {
                return None;
            }
            let hit = if record.value == RecordValue::LogicalSegment {
                segment_distance(record.coordinates, point) <= tolerance
            } else {
                record_bounds(&record).contains(point)
            };
            hit.then_some(ObjectRef {
                key: self.key(),
                object: record.object?,
            })
        })
    }
    #[must_use]
    pub fn pick_many(&self, area: Rect, visible: &SceneVisibility) -> Vec<ObjectRef> {
        if ![
            area.x,
            area.y,
            area.width,
            area.height,
            area.x + area.width,
            area.y + area.height,
        ]
        .iter()
        .all(|n| n.is_finite())
            || area.width <= 0.0
            || area.height <= 0.0
        {
            return vec![];
        }
        let mut seen = std::collections::BTreeSet::new();
        self.records()
            .filter_map(|(record, source)| {
                if !self.visible(&record, source, visible) {
                    return None;
                }
                let hit = if record.value == RecordValue::LogicalSegment {
                    segment_intersects(record.coordinates, area)
                } else {
                    record_bounds(&record).intersects(area)
                };
                let object = record.object?;
                (hit && seen.insert(object)).then_some(ObjectRef {
                    key: self.key(),
                    object,
                })
            })
            .collect()
    }
    pub(crate) fn visible(
        &self,
        record: &TileRecord,
        source: Option<ObjectId>,
        visible: &SceneVisibility,
    ) -> bool {
        visible.show_source(record.layer, source)
            && (record.layer != LayerKind::Pins
                || record
                    .technology_layer()
                    .map_or(!visible.any_hidden_technology(), |id| {
                        visible.show_technology(id)
                    }))
            && (matches!(self, Self::Endpoint { .. })
                || visible.show(LayerKind::LogicalConnections))
    }
    // Keep selectable logical identity separate from the physical geometry source.
    pub(crate) fn records(
        &self,
    ) -> impl DoubleEndedIterator<Item = (TileRecord, Option<ObjectId>)> + '_ {
        let (connections, endpoints, endpoint) = match self {
            Self::Net { page, .. } => {
                (page.connections.as_slice(), page.endpoints.as_slice(), None)
            }
            Self::Endpoint { object, geometry } => {
                (&[][..], &[][..], Some((object.object, *geometry)))
            }
        };
        connections
            .iter()
            .map(|connection| {
                (
                    TileRecord {
                        layer: LayerKind::LogicalConnections,
                        object: match self {
                            Self::Net { page, .. } => Some(page.net),
                            Self::Endpoint { .. } => None,
                        },
                        coordinates: connection.coordinates,
                        value: RecordValue::LogicalSegment,
                    },
                    None,
                )
            })
            .chain(
                endpoints
                    .iter()
                    .map(|endpoint| (endpoint.object, endpoint.geometry))
                    .chain(endpoint)
                    .filter_map(|(object, geometry)| {
                        let EndpointGeometry::Available {
                            source,
                            bounds,
                            technology_layer,
                            ..
                        } = geometry
                        else {
                            return None;
                        };
                        Some((
                            TileRecord {
                                layer: LayerKind::Pins,
                                object: Some(object),
                                coordinates: bounds,
                                value: technology_layer
                                    .map_or(RecordValue::Rectangle, RecordValue::LayerRectangle),
                            },
                            Some(source),
                        ))
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_view::{
        ObjectId, ObjectKind, SessionId,
        response::{ConnectionKind, JoinedNet, LogicalConnection, NetEndpoint},
    };
    fn object(kind: ObjectKind, raw: u32) -> ObjectId {
        ObjectId { kind, raw }
    }
    fn pin_page() -> (ViewKey, NetPage) {
        let key = ViewKey {
            session: SessionId([7; 16]),
            design: 1,
            generation: 0,
            epoch: 3,
            revision: 0,
        };
        let pin = object(ObjectKind::Pin, 0);
        let net = object(ObjectKind::Net, 2);
        let page = NetPage {
            net,
            joined: JoinedNet::Available { net },
            total_endpoints: 2,
            omitted_endpoints: 0,
            unavailable_geometry: 0,
            omitted_connections: 0,
            endpoints: vec![
                NetEndpoint {
                    object: pin,
                    owner: object(ObjectKind::Instance, 9),
                    name: "CLK".into(),
                    bit: None,
                    net,
                    geometry: EndpointGeometry::Available {
                        source: pin,
                        bounds: [100, 200, 120, 240],
                        anchor: [100, 200],
                        technology_layer: None,
                    },
                },
                NetEndpoint {
                    object: object(ObjectKind::Port, 1),
                    owner: object(ObjectKind::Module, 0),
                    name: "input".into(),
                    bit: None,
                    net,
                    geometry: EndpointGeometry::Available {
                        source: object(ObjectKind::IoPin, 7),
                        bounds: [500, 200, 520, 240],
                        anchor: [500, 200],
                        technology_layer: None,
                    },
                },
            ],
            connections: vec![LogicalConnection {
                kind: ConnectionKind::LogicalConnection,
                from: pin,
                to: object(ObjectKind::Port, 1),
                coordinates: [100, 200, 500, 200],
            }],
        };
        (key, page)
    }
    #[test]
    fn real_endpoint_and_logical_segment_pick_full_identity_only_when_visible() {
        let (key, page) = pin_page();
        let pin = page.endpoints[0].object;
        let net = page.net;
        let overlay = InspectionOverlay::Net { key, page: &page };
        let mut visible = SceneVisibility::default();
        visible.set(LayerKind::LogicalConnections, true);
        assert_eq!(
            overlay.pick([110.0, 220.0], 0.0, &visible),
            Some(ObjectRef { key, object: pin })
        );
        assert_eq!(
            overlay.pick([300.0, 200.0], 1.0, &visible),
            Some(ObjectRef { key, object: net })
        );
        visible.port_pins = false;
        assert_eq!(overlay.pick([510.0, 220.0], 0.0, &visible), None);
        assert_eq!(
            overlay.pick([110.0, 220.0], 0.0, &visible),
            Some(ObjectRef { key, object: pin })
        );
        visible.port_pins = true;
        visible.cell_pins = false;
        assert_eq!(overlay.pick([110.0, 220.0], 0.0, &visible), None);
        assert_eq!(
            overlay.pick([510.0, 220.0], 0.0, &visible),
            Some(ObjectRef {
                key,
                object: object(ObjectKind::Port, 1)
            })
        );
        assert_eq!(
            overlay.pick([300.0, 200.0], 1.0, &visible),
            Some(ObjectRef { key, object: net })
        );
        visible.port_pins = false;
        assert_eq!(overlay.pick([110.0, 220.0], 0.0, &visible), None);
        assert_eq!(overlay.pick([510.0, 220.0], 0.0, &visible), None);
        assert_eq!(
            overlay.pick([300.0, 200.0], 1.0, &visible),
            Some(ObjectRef { key, object: net })
        );
        assert_eq!(
            overlay.pick_many(
                Rect {
                    x: 90.0,
                    y: 190.0,
                    width: 500.0,
                    height: 100.0
                },
                &visible
            ),
            vec![ObjectRef { key, object: net }]
        );
        visible.port_pins = true;
        visible.cell_pins = true;
        assert_eq!(
            overlay.pick_many(
                Rect {
                    x: 105.0,
                    y: 205.0,
                    width: 10.0,
                    height: 10.0
                },
                &visible
            ),
            vec![ObjectRef { key, object: pin }]
        );
        visible.set(LayerKind::LogicalConnections, false);
        assert_eq!(overlay.pick([110.0, 220.0], 0.0, &visible), None);
        assert_eq!(
            overlay.pick_many(
                Rect {
                    x: 90.0,
                    y: 190.0,
                    width: 500.0,
                    height: 100.0
                },
                &visible
            ),
            [] as [ObjectRef; 0]
        );
    }

    #[test]
    fn pin_categories_endpoint_filter_uses_geometry_source_and_keeps_selection_identity() {
        let key = ViewKey {
            session: SessionId([8; 16]),
            design: 1,
            generation: 2,
            epoch: 3,
            revision: 4,
        };
        let selected = ObjectRef {
            key,
            object: object(ObjectKind::Port, 0),
        };
        let mut visible = SceneVisibility::default();
        // A Port identity alone never supplies a pin category. The exact source does.
        for kind in [ObjectKind::IoPin, ObjectKind::Pin, ObjectKind::Port] {
            let overlay = InspectionOverlay::Endpoint {
                object: selected,
                geometry: EndpointGeometry::Available {
                    source: object(kind, 0),
                    bounds: [0, 0, 40, 40],
                    anchor: [0, 0],
                    technology_layer: None,
                },
            };
            for (ports, cells) in [(true, true), (false, true), (true, false), (false, false)] {
                visible.port_pins = ports;
                visible.cell_pins = cells;
                let shown = match kind {
                    ObjectKind::IoPin => ports,
                    ObjectKind::Pin => cells,
                    _ => ports || cells,
                };
                assert_eq!(
                    overlay.pick([10.0, 10.0], 0.0, &visible),
                    shown.then_some(selected),
                    "{kind:?}: {ports}/{cells}"
                );
                assert_eq!(
                    overlay.pick_many(
                        Rect {
                            x: 1.0,
                            y: 1.0,
                            width: 20.0,
                            height: 20.0
                        },
                        &visible
                    ),
                    if shown { vec![selected] } else { vec![] }
                );
            }
            visible.set(LayerKind::Pins, false);
            assert_eq!(overlay.pick([10.0, 10.0], 0.0, &visible), None);
            visible.set(LayerKind::Pins, true);
        }
    }
    #[test]
    fn endpoint_technology_filter_applies_to_picking() {
        let (key, mut page) = pin_page();
        if let EndpointGeometry::Available {
            technology_layer, ..
        } = &mut page.endpoints[0].geometry
        {
            *technology_layer = Some(42);
        } else {
            panic!("expected geometry");
        }
        let overlay = InspectionOverlay::Net { key, page: &page };
        let mut visible = SceneVisibility::default();
        visible.test_technology_scope(key, 1);
        visible.set(LayerKind::LogicalConnections, true);
        assert!(overlay.pick([110.0, 220.0], 0.0, &visible).is_some());
        assert!(visible.set_technology(42, false));
        assert!(overlay.pick([110.0, 220.0], 0.0, &visible).is_none());
    }
}
