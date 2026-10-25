//! `define_id!` used outside sc-core. sc-db has no `serde` or `schemars` feature of its
//! own, so the derives must come from the features of sc-core.

sc_core::define_id!(
    /// An ID defined outside sc-core.
    OutsideId, "outside"
);

#[test]
fn id_round_trips_through_json() {
    let id = OutsideId::new(42);
    let json = serde_json::to_string(&id).unwrap();
    assert_eq!(json, "42");
    let back: OutsideId = serde_json::from_str(&json).unwrap();
    assert_eq!(back, id);
    assert!(serde_json::from_str::<OutsideId>("-1").is_err());
}

#[test]
fn id_has_a_schema() {
    let schema = schemars::schema_for!(OutsideId);
    let value = serde_json::to_value(&schema).unwrap();
    assert_eq!(value["type"], "integer");
}

#[test]
fn id_matches_an_sc_core_id() {
    let outside = serde_json::to_value(OutsideId::new(7)).unwrap();
    let inside = serde_json::to_value(sc_core::id::InstId::new(7)).unwrap();
    assert_eq!(outside, inside);
    assert_eq!(
        serde_json::to_value(schemars::schema_for!(OutsideId)).unwrap()["type"],
        serde_json::to_value(schemars::schema_for!(sc_core::id::InstId)).unwrap()["type"],
    );
}
