//! `define_id!` used outside craft-core. craft-db has no `serde` or `schemars` feature of its
//! own, so the impls must come from the features of craft-core.

use serde_json::json;

craft_core::define_id!(
    /// An ID defined outside craft-core.
    ///
    /// It has two doc lines.
    OutsideId, "outside"
);

#[derive(schemars::JsonSchema)]
#[allow(dead_code)]
struct Holder {
    outside: OutsideId,
    inside: craft_core::id::InstId,
}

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
fn sc_core_id_schema_is_golden() {
    let schema = serde_json::to_value(schemars::schema_for!(craft_core::id::InstId)).unwrap();
    assert_eq!(
        schema,
        json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "title": "InstId",
            "description": "Identifies an instance.",
            "type": "integer",
            "format": "uint32",
            "minimum": 0
        })
    );
}

#[test]
fn outside_id_schema_has_its_description() {
    let schema = serde_json::to_value(schemars::schema_for!(OutsideId)).unwrap();
    assert_eq!(
        schema,
        json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "title": "OutsideId",
            "description": "An ID defined outside craft-core.\n\nIt has two doc lines.",
            "type": "integer",
            "format": "uint32",
            "minimum": 0
        })
    );
}

#[test]
fn ids_in_a_containing_schema_keep_descriptions() {
    let schema = serde_json::to_value(schemars::schema_for!(Holder)).unwrap();
    assert_eq!(
        schema["properties"],
        json!({
            "outside": { "$ref": "#/$defs/OutsideId" },
            "inside": { "$ref": "#/$defs/InstId" }
        })
    );
    assert_eq!(
        schema["$defs"],
        json!({
            "OutsideId": {
                "description": "An ID defined outside craft-core.\n\nIt has two doc lines.",
                "type": "integer",
                "format": "uint32",
                "minimum": 0
            },
            "InstId": {
                "description": "Identifies an instance.",
                "type": "integer",
                "format": "uint32",
                "minimum": 0
            }
        })
    );
}

#[test]
fn id_matches_an_sc_core_id() {
    let outside = serde_json::to_value(OutsideId::new(7)).unwrap();
    let inside = serde_json::to_value(craft_core::id::InstId::new(7)).unwrap();
    assert_eq!(outside, inside);
}
