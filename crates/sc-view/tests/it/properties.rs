use sc_view::{
    ObjectId, ObjectKind,
    response::{GeometryUnavailable, ObjectGeometry, Property, PropertyMaster, PropertyPage},
};

#[test]
fn property_pages_require_exact_geometry() {
    let missing = r#"{"object":{"kind":"instance","raw":0},"properties":[]}"#;
    let error = serde_json::from_str::<PropertyPage>(missing)
        .expect_err("properties without exact geometry must be rejected");
    assert!(error.to_string().contains("missing field `geometry`"));
}

#[test]
fn property_pages_round_trip_and_reject_unknown_fields() {
    let page = PropertyPage {
        object: ObjectId {
            kind: ObjectKind::Instance,
            raw: 7,
        },
        geometry: ObjectGeometry::Available {
            bounds: [-50, 20, 90, 70],
        },
        properties: vec![Property::Master(PropertyMaster::LibraryCell {
            raw: 3,
            name: "cell".into(),
        })],
    };
    let json = serde_json::to_string(&page).unwrap();
    assert_eq!(serde_json::from_str::<PropertyPage>(&json).unwrap(), page);
    let unknown_page = r#"{"object":{"kind":"instance","raw":7},"geometry":{"availability":"available","bounds":[-50,20,90,70]},"properties":[],"extra":0}"#;
    assert!(serde_json::from_str::<PropertyPage>(unknown_page).is_err());
    let unknown_master = r#"{"object":{"kind":"instance","raw":7},"geometry":{"availability":"available","bounds":[-50,20,90,70]},"properties":[{"property":"master","value":{"kind":"library_cell","raw":3,"name":"cell","extra":0}}]}"#;
    assert!(serde_json::from_str::<PropertyPage>(unknown_master).is_err());
    for reason in [
        GeometryUnavailable::Unplaced,
        GeometryUnavailable::MissingMaster,
        GeometryUnavailable::AggregateUnavailable,
    ] {
        let unavailable = PropertyPage {
            geometry: ObjectGeometry::Unavailable { reason },
            ..page.clone()
        };
        assert_eq!(
            serde_json::from_value::<PropertyPage>(serde_json::to_value(&unavailable).unwrap())
                .unwrap(),
            unavailable
        );
    }
    for geometry in [
        serde_json::Value::Null,
        serde_json::json!({"availability":"unknown"}),
        serde_json::json!({"availability":"unavailable","reason":"unknown"}),
        serde_json::json!({"availability":"available","bounds":[0,0,1,1],"extra":0}),
        serde_json::json!({"availability":"unavailable","reason":"unplaced","extra":0}),
    ] {
        let mut invalid = serde_json::to_value(&page).unwrap();
        invalid["geometry"] = geometry;
        assert!(serde_json::from_value::<PropertyPage>(invalid).is_err());
    }
}
