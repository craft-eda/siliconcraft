use sc_view::Validate;
use sc_view::error::{ErrorKind, ViewError};
use sc_view::identity::{ObjectId, ObjectKind};
use sc_view::limits::{LimitConfig, Limits};
use sc_view::request::{Hello, Request, SearchQuery, TileQuery};
use sc_view::{SessionId, ViewKey};
use serde_json::json;

#[test]
fn timing_requires_explicit_report_and_protocol_12() {
    let old = json!({"lease":1,"key":key_json(),"limit":1,"cursor":null,"object":null});
    assert!(
        decode_params::<sc_view::request::TimingQuery>(&old.to_string()).is_err(),
        "legacy timing request has no explicit report/check/analysis"
    );
    let error = decode_params::<Hello>(r#"{"version":{"major":1,"minor":1}}"#).unwrap_err();
    assert_eq!(error.kind, ErrorKind::IncompatibleProtocol);
    assert!(error.message.contains("expected 1.10"));
}

#[test]
fn direct_validation_uses_selected_policy() -> Result<(), Box<dyn std::error::Error>> {
    let limits = LimitConfig {
        string_bytes: Some(4),
        ..Default::default()
    }
    .resolve()?
    .limits;
    let query = SearchQuery {
        lease: sc_view::LeaseId(1),
        key: decode_params(&key_json().to_string())?,
        limit: 1,
        cursor: None,
        text: "abcde".into(),
    };
    let error = query.validate(&limits).unwrap_err();
    assert_eq!(error.kind, ErrorKind::InvalidParams);
    assert!(error.message.contains("text"));
    Ok(())
}

fn decode_params<T: serde::de::DeserializeOwned + Validate>(json: &str) -> Result<T, ViewError> {
    sc_view::decode_params(json, &Limits::default())
}

#[test]
fn cancel_requires_nonzero_request_id() -> Result<(), Box<dyn std::error::Error>> {
    use sc_view::request::CancelQuery;
    invalid::<CancelQuery>(&json!({"request":0}), "nonzero");
    for id in [1, u64::MAX] {
        assert_eq!(
            decode_params::<CancelQuery>(&json!({"request":id}).to_string())?
                .request
                .0,
            id
        );
    }
    Ok(())
}

#[test]
fn resolved_policy_controls_request_bounds() -> Result<(), Box<dyn std::error::Error>> {
    use sc_view::decode_params as decode_params_with_limits;
    let limits = LimitConfig {
        json_bytes: Some(256),
        string_bytes: Some(4),
        page_client_request: Some(2),
        page_server_max: Some(2),
        tile_records: Some(2),
        ..Default::default()
    }
    .resolve()?
    .limits;
    for (wire, field) in [
        (
            json!({"lease":1,"key":key_json(),"text":"abcde","limit":1}),
            "text",
        ),
        (
            json!({"lease":1,"key":key_json(),"text":"ok","limit":3}),
            "limit",
        ),
    ] {
        let err = decode_params_with_limits::<SearchQuery>(&wire.to_string(), &limits).unwrap_err();
        assert_eq!(err.kind, ErrorKind::InvalidParams);
        assert!(err.message.contains(field));
    }
    let nested = json!({"method":"search_query","params":{"lease":1,"key":key_json(),"text":"abcde","limit":1}});
    assert!(
        decode_params_with_limits::<Request>(&nested.to_string(), &limits)
            .unwrap_err()
            .message
            .contains("text")
    );
    let cursor = json!({"lease":1,"key":key_json(),"text":"ok","limit":1,"cursor":"abcde"});
    assert!(
        decode_params_with_limits::<SearchQuery>(&cursor.to_string(), &limits)
            .unwrap_err()
            .message
            .contains("cursor")
    );
    let mut tile = tile_json();
    tile["max_records"] = json!(3);
    assert!(
        decode_params_with_limits::<TileQuery>(&tile.to_string(), &limits)
            .unwrap_err()
            .message
            .contains("max_records")
    );
    let oversized = format!("{}{}", " ".repeat(257), "{}");
    assert!(
        decode_params_with_limits::<sc_view::request::AcquireLatest>(&oversized, &limits)
            .unwrap_err()
            .message
            .contains("json_bytes")
    );
    let large = format!("{}{{}}", " ".repeat(1_048_576));
    let larger = LimitConfig {
        json_bytes: Some(2_097_152),
        ..Default::default()
    }
    .resolve()?
    .limits;
    decode_params_with_limits::<sc_view::request::AcquireLatest>(&large, &larger)?;
    let too_large = LimitConfig {
        frame_bytes: Some(8_388_609),
        ..Default::default()
    }
    .resolve()
    .unwrap_err();
    assert!(too_large.message.contains("frame_bytes"));
    Ok(())
}

// Array serialization or a narrowed generation/epoch/revision loses wire identity.
#[test]
fn key_roundtrip_preserves_all_fields() -> Result<(), Box<dyn std::error::Error>> {
    let key = ViewKey {
        session: SessionId([0xab; 16]),
        design: u64::MAX,
        generation: u32::MAX,
        epoch: 42,
        revision: 0,
    };
    let wire = json!({
        "session": "abababababababababababababababab", "design": u64::MAX,
        "generation": u32::MAX, "epoch": 42, "revision": 0
    });
    assert_eq!(serde_json::to_value(key)?, wire);
    assert_eq!(serde_json::from_value::<ViewKey>(wire)?, key);
    let provisional = ViewKey {
        revision: 42,
        epoch: 0,
        ..key
    };
    assert_ne!(provisional, key);
    assert_eq!(
        serde_json::from_value::<ViewKey>(serde_json::to_value(provisional)?)?,
        provisional
    );
    Ok(())
}

fn key_json() -> serde_json::Value {
    json!({"session":"00112233445566778899aabbccddeeff","design":1,
        "generation":2,"epoch":3,"revision":0})
}

fn tile_json() -> serde_json::Value {
    json!({"lease":1,"key":key_json(),"rect":{"lo":{"x":0,"y":0},
        "hi":{"x":100,"y":100}},"lod":0,"min_area":0,"bounds":"clipped","layers":["instances"],"max_records":256})
}

fn invalid<T: serde::de::DeserializeOwned + Validate>(wire: &serde_json::Value, detail: &str) {
    let Err(error) = decode_params::<T>(&wire.to_string()) else {
        panic!("accepted {wire}")
    };
    assert_eq!(error.kind, ErrorKind::InvalidParams);
    assert_eq!(error.kind.code(), -32602);
    assert!(
        error.message.contains(detail),
        "{} does not mention {detail}",
        error.message
    );
}

// Permissive hex decoding would alias wire identities.
#[test]
fn session_rejects_noncanonical_hex() {
    for session in [
        "00112233445566778899AABBCCDDEEFF",
        "00",
        "00112233445566778899aabbccddeefg",
    ] {
        let mut key = key_json();
        key["session"] = json!(session);
        invalid::<ViewKey>(&key, "32 lowercase hexadecimal");
    }
}

// Missing identity parts and unrecognized table kinds must never be guessed.
#[test]
fn identity_rejects_unknown_and_missing_fields_and_kinds() {
    let mut key = key_json();
    key["freshness"] = json!(1);
    invalid::<ViewKey>(&key, "freshness");
    let mut key = key_json();
    key.as_object_mut().unwrap().remove("epoch");
    invalid::<ViewKey>(&key, "epoch");
    invalid::<ObjectId>(&json!({"kind":"aggregate","raw":1}), "aggregate");
    invalid::<ObjectId>(&json!({"kind":"instance","raw":1,"extra":1}), "extra");
    assert_eq!(ObjectKind::Instance.tag(), 2);
}

// Inverting either rectangle axis, duplicate layers, or losing any hard bound is unsafe.
#[test]
fn tile_rejects_invalid_rect_lod_layers_and_limits() -> Result<(), Box<dyn std::error::Error>> {
    let tile = decode_params::<TileQuery>(&tile_json().to_string())?;
    assert_eq!(tile.rect.hi.x, 100);
    let mut missing = tile_json();
    missing.as_object_mut().unwrap().remove("bounds");
    invalid::<TileQuery>(&missing, "bounds");
    let mut missing_area = tile_json();
    missing_area.as_object_mut().unwrap().remove("min_area");
    invalid::<TileQuery>(&missing_area, "min_area");
    for area in [0, 42, u64::MAX] {
        let mut wire = tile_json();
        wire["min_area"] = json!(area);
        let query = decode_params::<TileQuery>(&wire.to_string())?;
        assert_eq!(query.min_area, area);
        assert_eq!(serde_json::to_value(&query)?["min_area"], json!(area));
    }
    for (field, value, detail) in [
        ("lod", json!(4), "lod"),
        ("min_area", json!(-1), "integer"),
        ("bounds", json!("future"), "future"),
        ("layers", json!(["instances", "instances"]), "layers"),
        ("layers", json!(["future_layer"]), "future_layer"),
        ("max_records", json!(0), "max_records"),
        ("max_records", json!(65537), "max_records"),
        (
            "rect",
            json!({"lo":{"x":100,"y":0},"hi":{"x":0,"y":100}}),
            "rect",
        ),
        (
            "rect",
            json!({"lo":{"x":0,"y":100},"hi":{"x":100,"y":0}}),
            "rect",
        ),
        (
            "rect",
            json!({"lo":{"x":0,"y":0,"z":0},"hi":{"x":100,"y":100}}),
            "z",
        ),
    ] {
        let mut wire = tile_json();
        wire[field] = value;
        invalid::<TileQuery>(&wire, detail);
    }
    let mut max = tile_json();
    max["lod"] = json!(3);
    max["max_records"] = json!(65536);
    decode_params::<TileQuery>(&max.to_string())?;
    Ok(())
}

// Required limits cannot silently use a policy default.
#[test]
fn page_limit_is_required_and_bounded() -> Result<(), Box<dyn std::error::Error>> {
    let base = json!({"lease":1,"key":key_json(),"text":"cell"});
    invalid::<SearchQuery>(&base, "limit");
    for limit in [0, 1025] {
        let mut wire = base.clone();
        wire["limit"] = json!(limit);
        invalid::<SearchQuery>(&wire, "limit");
    }
    let mut wire = base;
    wire["limit"] = json!(1024);
    decode_params::<SearchQuery>(&wire.to_string())?;
    wire["text"] = json!("x".repeat(4097));
    invalid::<SearchQuery>(&wire, "text");
    wire["text"] = json!("ok");
    wire["cursor"] = json!("x".repeat(4097));
    invalid::<SearchQuery>(&wire, "cursor");
    Ok(())
}

// Unknown methods and version negotiation must remain distinguishable.
#[test]
fn version_and_request_tags_are_explicit() -> Result<(), Box<dyn std::error::Error>> {
    let hello = decode_params::<Hello>(r#"{"version":{"major":1,"minor":10}}"#)?;
    assert_eq!(hello.version.major, 1);
    invalid::<Hello>(
        &json!({"version":{"major":1,"minor":10},"guess":true}),
        "guess",
    );
    let error = decode_params::<Hello>(r#"{"version":{"major":2,"minor":0}}"#).unwrap_err();
    assert_eq!(error.kind, ErrorKind::IncompatibleProtocol);
    assert_eq!(error.kind.code(), -32001);
    invalid::<Request>(&json!({"method":"guess","params":{}}), "guess");
    decode_params::<Request>(&json!({"method":"tile_query","params":tile_json()}).to_string())?;
    Ok(())
}

#[test]
fn wire_tags_and_request_envelopes_are_stable() -> Result<(), Box<dyn std::error::Error>> {
    use sc_view::request::LayerKind;
    use sc_view::response::Availability;

    assert_eq!(serde_json::to_value(ObjectKind::IoPin)?, json!("io_pin"));
    assert_eq!(
        serde_json::to_value(LayerKind::LogicalConnections)?,
        json!("logical_connections")
    );
    assert_eq!(
        serde_json::to_value(Availability::<u32>::Unavailable {
            reason: "disabled".into()
        })?,
        json!({"availability":"unavailable","reason":"disabled"})
    );
    let request: Request =
        serde_json::from_value(json!({"method":"tile_query","params":tile_json()}))?;
    assert_eq!(
        serde_json::to_value(request)?,
        json!({"method":"tile_query","params":tile_json()})
    );
    invalid::<Request>(
        &json!({"method":"tile_query","params":tile_json(),"extra":true}),
        "extra",
    );
    invalid::<Request>(&json!({"method":"tile_query"}), "params");
    Ok(())
}

// Configuration resolution must say precisely which omitted policy values were selected.
#[test]
fn omitted_config_reports_exact_selected_defaults() -> Result<(), Box<dyn std::error::Error>> {
    let resolved = LimitConfig::default().resolve()?;
    assert_eq!(resolved.limits, Limits::default());
    assert_eq!(
        resolved.startup_note.as_deref(),
        Some(
            "Selected application-policy defaults: cache_bytes=134217728, connections=8, frame_bytes=8388608, histogram_edges=1023, json_bytes=1048576, lease_global=8, lease_idle_ms=60000, lease_per_client=1, lease_renew_ms=20000, output_bytes_per_client=8388608, page_client_request=256, page_server_max=1024, prefetch_requests=2, query_check_visits=1024, query_queue=16, query_soft_deadline_ms=2000, query_workers=2, refresh_ms=200, requests_per_client=8, string_bytes=4096, tile_label_bytes=1048576, tile_records=65536, tile_requests=8, timing_points=65536, transient_bytes=1048576, transient_entries=1024, view_bytes=536870912."
        )
    );
    let mut full = serde_json::to_value(&resolved.limits)?;
    let config: LimitConfig = serde_json::from_value(full.clone())?;
    assert_eq!(config.resolve()?.startup_note, None);
    full.as_object_mut().unwrap().remove("refresh_ms");
    let config: LimitConfig = serde_json::from_value(full)?;
    assert_eq!(
        config.resolve()?.startup_note.as_deref(),
        Some("Selected application-policy defaults: refresh_ms=200.")
    );
    Ok(())
}

// Zero limits and conflicting budgets must fail at startup, before resource allocation.
#[test]
fn config_rejects_zero_unknown_and_inconsistent_values() -> Result<(), Box<dyn std::error::Error>> {
    let mut wire = serde_json::to_value(Limits::default())?;
    for (field, value) in [
        ("connections", 0),
        ("json_bytes", 8_388_609),
        ("prefetch_requests", 9),
        ("lease_renew_ms", 60000),
        ("page_client_request", 1025),
    ] {
        let mut bad = wire.clone();
        bad[field] = json!(value);
        let error = serde_json::from_value::<LimitConfig>(bad)?
            .resolve()
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::InvalidParams);
        assert!(error.message.contains(field), "{}", error.message);
    }
    wire["unknown"] = json!(1);
    assert!(
        serde_json::from_value::<LimitConfig>(wire)
            .unwrap_err()
            .to_string()
            .contains("unknown")
    );
    Ok(())
}

// Mapping mistakes here would collapse recovery decisions at the transport boundary.
#[test]
fn error_codes_and_identity_are_stable() -> Result<(), Box<dyn std::error::Error>> {
    for (kind, code) in [
        (ErrorKind::Parse, -32700),
        (ErrorKind::InvalidRequest, -32600),
        (ErrorKind::MethodNotFound, -32601),
        (ErrorKind::InvalidParams, -32602),
        (ErrorKind::IncompatibleProtocol, -32001),
        (ErrorKind::StaleView, -32002),
        (ErrorKind::LeaseExpired, -32003),
        (ErrorKind::ResourceExhausted, -32004),
        (ErrorKind::Cancelled, -32005),
        (ErrorKind::ReadOnly, -32006),
        (ErrorKind::Busy, -32007),
        (ErrorKind::Unavailable, -32008),
        (ErrorKind::Internal, -32603),
    ] {
        assert_eq!(kind.code(), code);
    }
    let key = decode_params::<ViewKey>(&key_json().to_string())?;
    let error = ViewError::new(ErrorKind::StaleView, "view replaced").with_key(key);
    assert_eq!(error.session, Some(key.session));
    assert_eq!(
        serde_json::from_str::<ViewError>(&serde_json::to_string(&error)?)?,
        error
    );
    Ok(())
}
