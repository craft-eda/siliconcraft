use sc_view::{
    ObjectId, ObjectKind,
    response::{
        ConnectionKind, EndpointGeometry, EndpointUnavailable, JoinedNet, LogicalConnection,
        NetEndpoint, NetPage,
    },
};

#[test]
fn net_projection_roundtrips_with_explicit_logical_line_and_rejects_unknown_fields() {
    let net = ObjectId {
        kind: ObjectKind::Net,
        raw: 7,
    };
    let pin = ObjectId {
        kind: ObjectKind::Pin,
        raw: 2,
    };
    let page = NetPage {
        net,
        joined: JoinedNet::Available { net },
        total_endpoints: 2,
        omitted_endpoints: 1,
        unavailable_geometry: 1,
        omitted_connections: 0,
        endpoints: vec![NetEndpoint {
            object: pin,
            owner: ObjectId {
                kind: ObjectKind::Instance,
                raw: 1,
            },
            name: "a".into(),
            bit: Some(-1),
            net,
            geometry: EndpointGeometry::Unavailable {
                reason: EndpointUnavailable::MissingShapes,
            },
        }],
        connections: vec![LogicalConnection {
            kind: ConnectionKind::LogicalConnection,
            from: pin,
            to: ObjectId {
                kind: ObjectKind::Port,
                raw: 1,
            },
            coordinates: [1, 2, 3, 4],
        }],
    };
    let json = serde_json::to_string(&page).unwrap();
    assert!(json.contains("\"kind\":\"logical_connection\""));
    assert_eq!(serde_json::from_str::<NetPage>(&json).unwrap(), page);
    let mut value = serde_json::to_value(&page).unwrap();
    value
        .as_object_mut()
        .unwrap()
        .insert("unknown".into(), true.into());
    assert!(
        serde_json::from_value::<NetPage>(value)
            .unwrap_err()
            .to_string()
            .contains("unknown field")
    );
    assert!(
        serde_json::from_str::<EndpointGeometry>(
            r#"{"availability":"unavailable","reason":"missing_shapes","anchor":[0,0]}"#
        )
        .unwrap_err()
        .to_string()
        .contains("unknown field")
    );
    assert!(
        serde_json::from_str::<JoinedNet>(
            r#"{"availability":"available","net":{"kind":"net","raw":0},"extra":1}"#
        )
        .unwrap_err()
        .to_string()
        .contains("unknown field")
    );
}

#[test]
fn endpoint_technology_layer_round_trips() {
    let endpoint = EndpointGeometry::Available {
        source: sc_view::ObjectId {
            kind: sc_view::ObjectKind::Pin,
            raw: 1,
        },
        bounds: [0, 0, 10, 10],
        anchor: [0, 0],
        technology_layer: Some(7),
    };
    let json = serde_json::to_string(&endpoint).unwrap();
    assert!(json.contains("\"technology_layer\":7"));
    assert_eq!(
        serde_json::from_str::<EndpointGeometry>(&json).unwrap(),
        endpoint
    );
}
