#![allow(clippy::unwrap_used, reason = "strict transport fixtures")]
use sc_view::{
    LeaseId, SessionId, Validate, ViewKey,
    error::ErrorKind,
    limits::{LimitConfig, Limits},
    request::{Hello, Request, Version},
    timing::*,
};
use serde_json::{Value, json};
fn key() -> ViewKey {
    ViewKey {
        session: SessionId([7; 16]),
        design: 1,
        generation: 2,
        epoch: 3,
        revision: 4,
    }
}
fn analysis() -> AnalysisId {
    AnalysisId {
        key: key(),
        configuration: Digest32([3; 32]),
    }
}
fn wire(report: Value) -> Value {
    let mut wire = json!({"lease":1,"key":key()});
    wire["query"] = report;
    wire
}
fn decode(report: Value, limits: &Limits) -> Result<TimingQuery, sc_view::error::ViewError> {
    sc_view::decode_params(&wire(report).to_string(), limits)
}
#[test]
fn full_identity_and_canonical_digest_are_required() {
    for digest in [
        "",
        &"0".repeat(63),
        &"0".repeat(65),
        &"A".repeat(64),
        &"g".repeat(64),
    ] {
        let e = serde_json::from_value::<Digest32>(json!(digest)).unwrap_err();
        assert!(e.to_string().contains("64 lowercase hexadecimal"));
    }
    let id = analysis();
    assert_eq!(serde_json::from_value::<AnalysisId>(json!(id)).unwrap(), id);
    for field in ["session", "design", "generation", "epoch", "revision"] {
        let mut changed = key();
        match field {
            "session" => changed.session = SessionId([8; 16]),
            "design" => changed.design += 1,
            "generation" => changed.generation += 1,
            "epoch" => changed.epoch += 1,
            _ => changed.revision += 1,
        }
        let e = decode(
            json!({"report":"summary","analysis":AnalysisId{key:changed,..id},"check":"setup"}),
            &Limits::default(),
        )
        .unwrap_err();
        assert_eq!(e.kind, ErrorKind::InvalidParams);
        assert!(e.message.contains("analysis key"));
    }
    let mut missing = json!(id);
    missing.as_object_mut().unwrap().remove("configuration");
    assert!(serde_json::from_value::<AnalysisId>(missing).is_err());
}
#[test]
fn new_optional_response_fields_must_be_explicit_null_or_value() {
    let mut capability = json!({"configuration":null,"positive_analysis":false});
    capability.as_object_mut().unwrap().remove("configuration");
    assert!(
        serde_json::from_value::<TimingCapability>(capability).is_err(),
        "missing configuration must not become implicit null"
    );
    let view = json!({"report":"availability","analysis":null,"configuration":null,"scenario":0,"library":null,"reasons":["missing_constraints","missing_library","missing_configuration"]});
    for field in ["analysis", "configuration", "library"] {
        let mut missing = view.clone();
        missing.as_object_mut().unwrap().remove(field);
        assert!(
            serde_json::from_value::<TimingView>(missing).is_err(),
            "missing {field}"
        );
    }
}
#[test]
fn required_report_parameters_and_negotiated_bounds_are_enforced() {
    let limits = LimitConfig {
        timing_points: Some(2),
        histogram_edges: Some(2),
        page_server_max: Some(2),
        page_client_request: Some(2),
        ..Default::default()
    }
    .resolve()
    .unwrap()
    .limits;
    decode(json!({"report":"availability"}), &limits).unwrap();
    let summary = json!({"report":"summary","analysis":analysis(),"check":"hold"});
    decode(summary.clone(), &limits).unwrap();
    for field in ["analysis", "check"] {
        let mut v = summary.clone();
        v.as_object_mut().unwrap().remove(field);
        assert!(decode(v, &limits).unwrap_err().message.contains(field));
    }
    for edges in [json!([0, 0]), json!([2, 1]), json!([0, 1, 2])] {
        let e = decode(
            json!({"report":"histogram","analysis":analysis(),"check":"setup","edges_ps":edges}),
            &limits,
        )
        .unwrap_err();
        assert_eq!(e.kind, ErrorKind::InvalidParams);
        assert!(e.message.contains("edges_ps"));
    }
    for edges in [json!([]), json!([-1, 0])] {
        decode(
            json!({"report":"histogram","analysis":analysis(),"check":"setup","edges_ps":edges}),
            &limits,
        )
        .unwrap();
    }
    let direct = TimingQuery {
        lease: LeaseId(1),
        key: key(),
        query: TimingRequest::Histogram {
            analysis: analysis(),
            check: Check::Setup,
            edges_ps: vec![f64::NAN],
        },
    };
    assert!(
        direct
            .validate(&limits)
            .unwrap_err()
            .message
            .contains("finite")
    );
    for points in [0, 3] {
        let e=decode(json!({"report":"paths","analysis":analysis(),"check":"setup","endpoint":null,"through":null,"limit":1,"max_points":points}),&limits).unwrap_err();
        assert!(e.message.contains("max_points"));
    }
    let bad=decode(json!({"report":"endpoints","analysis":analysis(),"check":"setup","endpoint":{"kind":"instance","raw":0},"limit":1}),&limits).unwrap_err();
    assert!(bad.message.contains("pin or port"));
    let mut local = Limits::default();
    local.negotiate(&limits).unwrap();
    assert_eq!(local.timing_points, 2);
    assert_eq!(local.histogram_edges, 2);
    for (field, value) in [("timing_points", 65537), ("histogram_edges", 1024)] {
        let mut bad = json!(Limits::default());
        bad[field] = json!(value);
        let bad: Limits = serde_json::from_value(bad).unwrap();
        assert!(bad.validate_config().unwrap_err().message.contains(field));
    }
}

#[cfg(unix)]
fn response(id: u64, result: Value) -> Vec<u8> {
    let mut envelope = json!({"jsonrpc":"2.0","id":id.to_string()});
    envelope["result"] = result;
    sc_view::frame::encode_frame(
        &sc_view::frame::Frame {
            kind: sc_view::frame::FrameKind::Json,
            request_id: id,
            payload: serde_json::to_vec(&envelope).unwrap(),
        },
        &Limits::default(),
    )
    .unwrap()
}
#[cfg(unix)]
fn decoder() -> sc_view::client::ResponseDecoder {
    let mut d = sc_view::client::ResponseDecoder::new(Limits::default()).unwrap();
    d.expect(
        sc_view::RequestId(1),
        &Request::Hello(Hello {
            version: Version::CURRENT,
        }),
    )
    .unwrap();
    d.feed(&response(1,json!({"version":Version::CURRENT,"status":sc_view::response::SessionStatus::query_only(key().session, Some(key())),"limits":Limits::default(),"timing":{"configuration":analysis().configuration,"positive_analysis":false}}))).unwrap();
    d.expect(
        sc_view::RequestId(2),
        &Request::TimingQuery(TimingQuery {
            lease: LeaseId(1),
            key: key(),
            query: TimingRequest::Availability,
        }),
    )
    .unwrap();
    d
}
#[cfg(unix)]
#[test]
fn client_rejects_hello_version_capability_and_limit_shape_mismatches() {
    let base = json!({"version":Version::CURRENT,"status":sc_view::response::SessionStatus::query_only(key().session, Some(key())),"limits":Limits::default(),"timing":{"configuration":null,"positive_analysis":false}});
    for case in [
        "version",
        "positive_analysis",
        "configuration",
        "timing_points",
        "histogram_edges",
    ] {
        let mut bad = base.clone();
        let (kind, detail) = match case {
            "version" => {
                bad["version"]["minor"] = json!(4);
                (
                    ErrorKind::IncompatibleProtocol,
                    "version 1.4 is unsupported; expected 1.10",
                )
            }
            "positive_analysis" => {
                bad["timing"][case] = json!(true);
                (
                    ErrorKind::InvalidRequest,
                    "positive timing analysis is unsupported",
                )
            }
            "configuration" => {
                bad["timing"].as_object_mut().unwrap().remove(case);
                (ErrorKind::InvalidRequest, "invalid response result")
            }
            _ => {
                bad["limits"].as_object_mut().unwrap().remove(case);
                (ErrorKind::InvalidRequest, "invalid response result")
            }
        };
        let mut decoder = sc_view::client::ResponseDecoder::new(Limits::default()).unwrap();
        decoder
            .expect(
                sc_view::RequestId(1),
                &Request::Hello(Hello {
                    version: Version::CURRENT,
                }),
            )
            .unwrap();
        let error = decoder.feed(&response(1, bad)).unwrap_err();
        assert_eq!(error.kind, kind, "{case}");
        assert!(error.message.contains(detail), "{case}: {}", error.message);
    }
}
#[cfg(unix)]
#[test]
fn client_rejects_malformed_timing_replies_and_retains_typed_negative_reply() {
    let good = json!({"key":key(),"data":{"report":"availability","analysis":null,"configuration":analysis().configuration,"scenario":0,"library":null,"reasons":["missing_constraints","missing_library"]},"truncated":false,"next":null});
    let mut d = decoder();
    let mut out = d.feed(&response(2, good.clone())).unwrap();
    let sc_view::client::ViewReply::Timing(reply) = out.remove(0).1.unwrap() else {
        panic!("wrong reply")
    };
    assert_eq!(
        reply.data.reasons,
        vec![
            TimingUnavailable::MissingConstraints,
            TimingUnavailable::MissingLibrary
        ]
    );
    for (path, value) in [
        ("scenario", json!(1)),
        ("configuration", json!(Digest32([4; 32]))),
        ("report", json!("summary")),
        ("analysis", json!(analysis())),
        ("reasons", json!([])),
        ("reasons", json!(["missing_library", "missing_constraints"])),
        (
            "reasons",
            json!([
                "missing_constraints",
                "missing_constraints",
                "missing_library"
            ]),
        ),
        (
            "reasons",
            json!(["bounded_analysis_unsupported", "missing_library"]),
        ),
        ("reasons", json!(["missing_constraints"])),
    ] {
        let mut bad = good.clone();
        bad["data"][path] = value;
        let e = decoder().feed(&response(2, bad)).unwrap_err();
        assert_eq!(e.kind, ErrorKind::InvalidRequest, "{path}");
    }
    for field in ["next", "truncated"] {
        let mut bad = good.clone();
        bad[field] = if field == "next" {
            json!("cursor")
        } else {
            json!(true)
        };
        assert!(decoder().feed(&response(2, bad)).is_err());
    }
    let mut unknown = good;
    unknown["data"]["unknown"] = json!(true);
    assert!(decoder().feed(&response(2, unknown)).is_err());
}
