#![allow(
    clippy::needless_pass_by_value,
    reason = "owned JSON fixtures keep call sites independent and are discarded before measured windows"
)]
use super::*;
use sc_view::{
    RequestId, SessionId, ViewKey,
    cache::ReplyHandle,
    client::{ResponseDecoder, ViewReply},
    frame::{Frame, FrameKind, encode_frame},
    limits::Limits,
    observation::{Observation, ObservationsQuery, RawObservationPage},
    request::Request,
};
use serde_json::{Value, json};

pub(super) fn key() -> ViewKey {
    ViewKey {
        session: SessionId([7; 16]),
        design: 1,
        generation: 0,
        epoch: 0,
        revision: 0,
    }
}
pub(super) fn current(attempt: u64, done: u64, total: u64) -> Value {
    json!({"attempt":attempt,"step":"db.stats.s1","step_truncated":false,"state":"ok","progress":{"done":done,"total":total},"key":key(),"readiness":"ready","publication":"queued"})
}
pub(super) fn page(records: Vec<Value>, after: u64, last: u64) -> Value {
    let through = records
        .last()
        .map_or(after, |record| record["sequence"].as_u64().unwrap());
    json!({"session":key().session,"after":after,"through":through,"first_sequence":1,"last_sequence":last,"dropped_before":0,"stream_state":"live","current":current(1,10,10),"records":records,"more":through<last})
}
pub(super) fn record(sequence: u64, body: Value) -> Value {
    json!({"sequence":sequence,"attempt":1,"step":"db.stats.s1","step_truncated":false,"view":null,"body":body})
}
pub(super) fn diagnostic(seq: u32) -> Value {
    json!({"id":{"attempt":1,"origin":"env","task":null,"seq":seq},"code":"API0005","declared_severity":"note","summary":"safe summary","summary_truncated":false})
}
pub(super) fn raw(value: Value, limit: u32, limits: &Limits) -> ReplyHandle<RawObservationPage> {
    raw_json(&serde_json::to_string(&value).unwrap(), limit, limits)
}
pub(super) fn raw_json(
    value: &str,
    limit: u32,
    limits: &Limits,
) -> ReplyHandle<RawObservationPage> {
    let after = serde_json::from_str::<Value>(value).unwrap()["after"]
        .as_u64()
        .unwrap();
    let mut decoder = ResponseDecoder::new(limits.clone()).unwrap();
    decoder
        .expect(
            RequestId(2),
            &Request::ObservationsQuery(ObservationsQuery {
                session: key().session,
                after,
                limit,
            }),
        )
        .unwrap();
    let frame = encode_frame(
        &Frame {
            kind: FrameKind::Json,
            request_id: 2,
            payload: format!("{{\"jsonrpc\":\"2.0\",\"id\":\"2\",\"result\":{value}}}")
                .into_bytes(),
        },
        limits,
    )
    .unwrap();
    let ViewReply::Observations(raw) = decoder.feed(&frame).unwrap().pop().unwrap().1.unwrap()
    else {
        panic!("actual validated observation owner")
    };
    raw
}

// Each caller lists its wire fields explicitly. Reversing every map also puts
// each internally tagged body's kind first or last, independently of Value's
// map serialization order. All fixture construction precedes allocation probes.
fn ordered_map(fields: &[(&str, &str)], forward: bool) -> String {
    let mut fields = fields.to_vec();
    if !forward {
        fields.reverse();
    }
    format!(
        "{{{}}}",
        fields
            .iter()
            .map(|(name, value)| format!("\"{name}\":{value}"))
            .collect::<Vec<_>>()
            .join(",")
    )
}

pub(super) fn historical_key() -> ViewKey {
    ViewKey {
        generation: 17,
        ..key()
    }
}

fn ordered_view(key: ViewKey, forward: bool) -> String {
    ordered_map(
        &[
            ("session", &serde_json::to_string(&key.session).unwrap()),
            ("design", &key.design.to_string()),
            ("generation", &key.generation.to_string()),
            ("epoch", &key.epoch.to_string()),
            ("revision", &key.revision.to_string()),
        ],
        forward,
    )
}

fn ordered_diagnostic(seq: &str, summary: &str, forward: bool) -> String {
    ordered_map(
        &[
            (
                "id",
                &ordered_map(
                    &[
                        ("attempt", "1"),
                        ("origin", "\"env\""),
                        ("task", if seq == "0" { "null" } else { "7" }),
                        ("seq", seq),
                    ],
                    forward,
                ),
            ),
            ("code", "\"API0005\""),
            ("declared_severity", "\"note\""),
            ("summary", summary),
            ("summary_truncated", "false"),
        ],
        forward,
    )
}

fn ordered_current(forward: bool) -> String {
    ordered_map(
        &[
            ("attempt", "1"),
            ("step", "\"db.stats.s1\""),
            ("step_truncated", "false"),
            ("state", "\"ok\""),
            (
                "progress",
                &ordered_map(&[("done", "10"), ("total", "10")], forward),
            ),
            ("key", &ordered_view(key(), forward)),
            ("readiness", "\"ready\""),
            ("publication", "\"queued\""),
        ],
        forward,
    )
}

pub(super) fn ordered_witness(forward: bool, summary_present: bool) -> String {
    let summary = if summary_present {
        "\"ordered summary\""
    } else {
        "null"
    };
    let bodies = [
        ordered_map(
            &[("kind", "\"gap\""), ("first", "1"), ("last", "1")],
            forward,
        ),
        ordered_map(
            &[("kind", "\"progress\""), ("done", "3"), ("total", "100")],
            forward,
        ),
        ordered_map(
            &[
                ("kind", "\"step_state\""),
                ("state", "\"running\""),
                ("readiness", "\"unavailable\""),
                ("publication", "\"detached\""),
            ],
            forward,
        ),
        ordered_map(
            &[
                ("kind", "\"diagnostic_preview\""),
                ("diagnostic", &ordered_diagnostic("0", summary, forward)),
            ],
            forward,
        ),
        ordered_map(
            &[
                ("kind", "\"accepted_diagnostic\""),
                ("diagnostic", &ordered_diagnostic("1", summary, forward)),
                ("disposition", "\"reported\""),
                ("final_severity", "\"warning\""),
            ],
            forward,
        ),
    ];
    let history = ordered_view(historical_key(), forward);
    let records = bodies
        .iter()
        .enumerate()
        .map(|(index, body)| {
            ordered_map(
                &[
                    ("sequence", &(index + 1).to_string()),
                    ("attempt", if index == 0 { "null" } else { "1" }),
                    (
                        "step",
                        if index == 0 {
                            "\"\""
                        } else {
                            "\"db.stats.s1\""
                        },
                    ),
                    ("step_truncated", "false"),
                    (
                        "view",
                        if (1..=2).contains(&index) {
                            &history
                        } else {
                            "null"
                        },
                    ),
                    ("body", body),
                ],
                forward,
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    ordered_map(
        &[
            ("session", &serde_json::to_string(&key().session).unwrap()),
            ("after", "0"),
            ("through", "5"),
            ("first_sequence", "2"),
            ("last_sequence", "5"),
            ("dropped_before", "1"),
            ("stream_state", "\"live\""),
            ("current", &ordered_current(forward)),
            ("records", &format!("[{records}]")),
            ("more", "false"),
        ],
        forward,
    )
}

pub(super) fn escaped(value: &Value) -> String {
    use std::fmt::Write as _;
    let text = serde_json::to_string(value).unwrap();
    let mut result = String::new();
    let mut string = false;
    for ch in text.chars() {
        if ch == '"' {
            string = !string;
            result.push(ch);
        } else if string {
            assert!(ch.is_ascii() && ch != '\\');
            write!(&mut result, "\\u{:04x}", u32::from(ch)).unwrap();
        } else {
            result.push(ch);
        }
    }
    result
}

#[test]
fn observation_ordered_optional_historical_decode_allocation() {
    use sc_view::observation::ObservationPage;
    for forward in [true, false] {
        for summary_present in [false, true] {
            let text = ordered_witness(forward, summary_present);
            assert_eq!(text.starts_with("{\"session\":"), forward);
            assert_eq!(text.contains("\"body\":{\"kind\":"), forward);
            for kind in [
                "gap",
                "progress",
                "step_state",
                "diagnostic_preview",
                "accepted_diagnostic",
            ] {
                assert_eq!(text.contains(&format!("\"kind\":\"{kind}\"}}")), !forward);
            }
            let mut preview = diagnostic(0);
            preview["summary"] = if summary_present {
                json!("ordered summary")
            } else {
                Value::Null
            };
            let mut final_diagnostic = preview.clone();
            final_diagnostic["id"]["task"] = json!(7);
            final_diagnostic["id"]["seq"] = json!(1);
            let gap = json!({"sequence":1,"attempt":null,"step":"","step_truncated":false,"view":null,"body":{"kind":"gap","first":1,"last":1}});
            let mut progress = record(2, json!({"kind":"progress","done":3,"total":100}));
            progress["view"] = json!(historical_key());
            let mut state = record(
                3,
                json!({"kind":"step_state","state":"running","readiness":"unavailable","publication":"detached"}),
            );
            state["view"] = json!(historical_key());
            let mut expected = page(
                vec![
                    gap,
                    progress,
                    state,
                    record(4, json!({"kind":"diagnostic_preview","diagnostic":preview})),
                    record(
                        5,
                        json!({"kind":"accepted_diagnostic","diagnostic":final_diagnostic,"disposition":"reported","final_severity":"warning"}),
                    ),
                ],
                0,
                5,
            );
            expected["first_sequence"] = json!(2);
            expected["dropped_before"] = json!(1);
            let expected: ObservationPage = serde_json::from_value(expected).unwrap();
            let raw = raw_json(&text, 5, &Limits::default());
            let (equal, measured) = sc_alloc_probe::measure_peak(|| {
                let decoded = raw.decode().unwrap();
                let equal = decoded == expected;
                drop(decoded);
                equal
            });
            assert!(
                equal,
                "decoded ordered fields differ from the full expected page"
            );
            let bound = decode_credit(raw.raw().len(), 5, 4096).unwrap();
            eprintln!(
                "ordered decode kind_first={forward} summary_present={summary_present} P={} bound={bound} measured={measured:?}",
                raw.raw().len()
            );
            assert!(measured.valid && measured.live_bytes == 0, "{measured:?}");
            assert!(measured.peak_bytes <= bound, "{measured:?}");
        }
    }
}

#[test]
fn observation_decode_all_variants_escaped_fields_and_error_certificate() {
    let limits = Limits::default();
    for string in [1, 6, 8, 4096] {
        for kind in [
            "progress",
            "step_state",
            "gap",
            "diagnostic_preview",
            "accepted_diagnostic",
        ] {
            if string < 8 && matches!(kind, "diagnostic_preview" | "accepted_diagnostic") {
                continue;
            }
            let body = match kind {
                "progress" => json!({"kind":kind,"done":u64::MAX,"total":0}),
                "step_state" => {
                    json!({"kind":kind,"state":"failed","readiness":"invalid_current","publication":"accounting_unavailable"})
                }
                "gap" => json!({"kind":kind,"first":1,"last":1}),
                _ => {
                    let mut diagnostic = diagnostic(0);
                    diagnostic["summary"] = json!("s".repeat(string));
                    if kind == "diagnostic_preview" {
                        json!({"kind":kind,"diagnostic":diagnostic})
                    } else {
                        json!({"kind":kind,"diagnostic":diagnostic,"disposition":"reported","final_severity":"note"})
                    }
                }
            };
            let mut record = record(1, body);
            record["step"] = json!("s".repeat(string));
            if kind == "gap" {
                record["attempt"] = Value::Null;
                record["step"] = json!("");
            }
            let mut value = page(vec![record], 0, 1);
            if kind == "gap" {
                value["first_sequence"] = json!(2);
                value["dropped_before"] = json!(1);
            }
            value["current"]["step"] = json!("s".repeat(string));
            let limits = Limits {
                string_bytes: string as u64,
                ..limits.clone()
            };
            let raw = raw_json(&escaped(&value), 1, &limits);
            let (done, measured) = sc_alloc_probe::measure_peak(|| {
                let decoded = raw.decode().unwrap();
                let done = (
                    decoded.records.len(),
                    decoded.current.step.as_ref().unwrap().len(),
                );
                drop(decoded);
                done
            });
            assert_eq!(done, (1, string));
            assert!(measured.valid && measured.live_bytes == 0, "{measured:?}");
            assert!(
                measured.peak_bytes <= decode_credit(raw.raw().len(), 1, string).unwrap(),
                "{kind} {string}: {measured:?}"
            );
        }
    }
    // A deliberately unvalidated typed-error fixture uses the broader P term.
    // It never enters the production validated-owner boundary.
    let mut value = page(vec![], 0, 0);
    value["current"]["publication"] = json!("q".repeat(4096));
    let text = escaped(&value);
    let (failed, measured) = sc_alloc_probe::measure_peak(|| {
        let decoded = serde_json::from_str::<sc_view::observation::ObservationPage>(&text);
        let failed = decoded.is_err();
        drop(decoded);
        failed
    });
    assert!(failed);
    assert!(measured.valid && measured.live_bytes == 0, "{measured:?}");
    assert!(
        measured.peak_bytes <= decode_credit(text.len(), 0, 4096).unwrap(),
        "{measured:?}"
    );
    // Each independent source-derived term remains part of the admission.
    assert_eq!(decode_credit(0, 0, 1), Some(3192));
    assert_eq!(
        decode_credit(0, 4, 1).unwrap() - decode_credit(0, 0, 1).unwrap(),
        4 * std::mem::size_of::<Observation>()
    );
    assert_eq!(
        decode_credit(0, 5, 1).unwrap() - decode_credit(0, 0, 1).unwrap(),
        12 * std::mem::size_of::<Observation>()
    );
    assert_eq!(decode_credit(0, 0, 0), None);
    assert_eq!(decode_credit(usize::MAX, 1, 4096), None);
}

#[test]
fn observation_decode_layout_and_allocation_witness() {
    let r = std::mem::size_of::<Observation>();
    let c = std::mem::size_of::<serde::__private229::de::Content<'static>>();
    let tuple = std::mem::size_of::<(
        serde::__private229::de::Content<'static>,
        serde::__private229::de::Content<'static>,
    )>();
    let ((), error) = sc_alloc_probe::measure_peak(|| {
        drop(serde_json::Error::io(std::io::Error::from_raw_os_error(0)));
    });
    eprintln!(
        "layout Observation size={r} align={} Content={c} tuple={tuple} ErrorImpl={error:?}",
        std::mem::align_of::<Observation>()
    );
    assert!(error.valid, "{error:?}");
    assert_eq!(error.live_bytes, 0);
    assert_eq!(c, CONTENT_BYTES);
    assert_eq!(tuple, 2 * c);
    assert_eq!(error.peak_bytes, ERROR_BOX_BYTES);
    for count in [0, 1, 4, 5, 8, 9, 16, 17, 32, 33, 64] {
        let records=(1..=count).map(|sequence|record(sequence,json!({"kind":"accepted_diagnostic","diagnostic":diagnostic(u32::try_from(sequence).unwrap()),"disposition":"reported","final_severity":"note"}))).collect();
        let raw = raw(
            page(records, 0, count),
            u32::try_from(count.max(1)).unwrap(),
            &Limits::default(),
        );
        let bound = decode_credit(raw.raw().len(), usize::try_from(count).unwrap(), 4096).unwrap();
        let (decoded, measured) = sc_alloc_probe::measure_peak(|| {
            let page = raw.decode().unwrap();
            let evidence = (
                page.records.len(),
                page.records.capacity(),
                page.current.progress.done,
                page.records.last().map(|record| record.sequence),
            );
            drop(page);
            evidence
        });
        eprintln!(
            "records={count} capacity={} P={} bound={bound} measured={measured:?}",
            decoded.1,
            raw.raw().len()
        );
        assert!(measured.valid, "{measured:?}");
        assert_eq!(measured.live_bytes, 0);
        assert!(measured.peak_bytes <= bound, "{measured:?} exceeds {bound}");
        assert_eq!(decoded.0, usize::try_from(count).unwrap());
        assert_eq!(decoded.2, 10);
        assert_eq!(decoded.3, (count > 0).then_some(count));
    }
}
