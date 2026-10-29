use sc_view::{
    ObjectId, ObjectKind,
    response::{Property, PropertyMaster, PropertyPage},
};

#[test]
fn property_pages_round_trip_and_reject_unknown_fields() {
    let page = PropertyPage {
        object: ObjectId {
            kind: ObjectKind::Instance,
            raw: 7,
        },
        properties: vec![Property::Master(PropertyMaster::LibraryCell {
            raw: 3,
            name: "cell".into(),
        })],
    };
    let json = serde_json::to_string(&page).unwrap();
    assert_eq!(serde_json::from_str::<PropertyPage>(&json).unwrap(), page);
    let unknown_page = r#"{"object":{"kind":"instance","raw":7},"properties":[],"extra":0}"#;
    assert!(serde_json::from_str::<PropertyPage>(unknown_page).is_err());
    let unknown_master = r#"{"object":{"kind":"instance","raw":7},"properties":[{"property":"master","value":{"kind":"library_cell","raw":3,"name":"cell","extra":0}}]}"#;
    assert!(serde_json::from_str::<PropertyPage>(unknown_master).is_err());
}
