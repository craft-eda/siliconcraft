use sc_view::{
    request::LayerKind,
    response::{LayerUnavailable, TileMetadata},
};

#[test]
fn tile_metadata_rejects_unknown_fields() {
    let json = r#"{"tile_id":1,"unavailable_layers":[],"technology_layers":[],"extra":true}"#;
    assert!(serde_json::from_str::<TileMetadata>(json).is_err());
    let missing = r#"{"tile_id":1,"unavailable_layers":[]}"#;
    assert!(serde_json::from_str::<TileMetadata>(missing).is_err());
    let json = r#"{"layer":"core","reason":"core unavailable","partial":false,"extra":true}"#;
    assert!(serde_json::from_str::<LayerUnavailable>(json).is_err());
    let value = TileMetadata {
        tile_id: 7,
        technology_layers: vec![],
        unavailable_layers: vec![LayerUnavailable {
            layer: LayerKind::Core,
            reason: "core unavailable".into(),
            partial: false,
        }],
    };
    assert_eq!(
        serde_json::from_str::<TileMetadata>(&serde_json::to_string(&value).unwrap()).unwrap(),
        value
    );
}
