//! Narrow envelopes do not materialize arbitrary command parameters.
use sc_view::{
    error::ErrorKind,
    limits::Limits,
    rpc::{self, Incoming},
};
#[global_allocator]
static ALLOC: sc_alloc_probe::Counting = sc_alloc_probe::Counting::new();
#[test]
fn rpc_versions_compare_json_string_values_and_duplicate_ids_are_uncorrelated() {
    let input = br#"{"jsonrpc":"2\u002e0","id":"1","method":"hello","params":{}}"#;
    let Incoming::Request(request) = rpc::decode(input, 1, &Limits::default()).unwrap() else {
        panic!("request")
    };
    assert_eq!(request.method, "hello");
    let error = rpc::decode(
        br#"{"jsonrpc":"2.0","id":"2","id":"1","method":"hello","params":{}}"#,
        1,
        &Limits::default(),
    )
    .unwrap_err();
    assert_eq!(error.id, None);
    assert_eq!(error.error.kind, ErrorKind::InvalidRequest);
    assert!(error.error.message.contains("duplicate"));
}
#[test]
fn rpc_skips_large_command_trees_and_limits_layers_before_collection_growth() {
    let input = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":\"1\",\"method\":\"command_request\",\"params\":{{\"data\":[{}]}}}}",
        "{},".repeat(50_000) + "{}"
    );
    let ((), measurement) = sc_alloc_probe::measure_peak(|| {
        let incoming = rpc::decode(input.as_bytes(), 1, &Limits::default()).unwrap();
        let Incoming::Request(request) = incoming else {
            panic!("request")
        };
        assert_eq!(request.method, "command_request");
    });
    assert!(measurement.valid);
    assert!(measurement.peak_bytes < 4096, "{measurement:?}");
    let key = r#""session":"00000000000000000000000000000000","design":1,"generation":0,"epoch":0,"revision":0"#;
    let input = format!(
        "{{\"lease\":1,\"key\":{{{key}}},\"rect\":{{\"lo\":{{\"x\":0,\"y\":0}},\"hi\":{{\"x\":1,\"y\":1}}}},\"lod\":0,\"min_area\":0,\"bounds\":\"clipped\",\"layers\":[{}],\"max_records\":1}}",
        "\"die\",".repeat(50_000) + "\"die\""
    );
    let ((), measurement) = sc_alloc_probe::measure_peak(|| {
        let e = sc_view::decode_params::<sc_view::request::TileQuery>(&input, &Limits::default())
            .unwrap_err();
        assert_eq!(e.kind, ErrorKind::InvalidParams);
        assert!(e.message.contains("unique"));
    });
    assert!(measurement.valid);
    assert!(measurement.peak_bytes < 4096, "{measurement:?}");
}
#[test]
fn valid_notification_with_positional_params_is_classified_for_silent_close() {
    let input = br#"{"jsonrpc":"2.0","method":"acquire_latest","params":[]}"#;
    assert!(matches!(
        rpc::decode(input, 0, &Limits::default()),
        Ok(Incoming::Notification)
    ));
}
#[test]
fn over_limit_method_notification_is_classified_before_application_policy() {
    let input = serde_json::to_vec(&serde_json::json!({"jsonrpc":"2.0","method":"x".repeat(4097)}))
        .unwrap();
    assert!(matches!(
        rpc::decode(&input, 0, &Limits::default()),
        Ok(Incoming::Notification)
    ));
    let error = rpc::decode(&input, 1, &Limits::default()).unwrap_err();
    assert_eq!(error.id, None);
    assert_eq!(error.error.kind, ErrorKind::InvalidRequest);
    assert!(error.error.message.contains("id"));
}
