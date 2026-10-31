use super::*;
use crate::panels::connected::metrics as paint;

fn backing(raw: &str, limit: usize) -> (Vec<u8>, Vec<Row>, usize) {
    let mut arena = vec![0; raw.len()];
    let mut rows = Vec::with_capacity(limit);
    let total = parse(raw, &mut arena, &mut rows).unwrap();
    (arena, rows, total)
}
#[test]
fn exact_tokens_fields_prefix_and_full_decoded_text() {
    let raw = r#"[{"value":1.0000000000000002,"name":"quote\"\\\n雪","iter":4294967295,"seq":4294967295,"step":"s.\u03b1"},{"step":"","seq":0,"iter":null,"name":"","value":0},{"step":"omitted","seq":2,"iter":null,"name":"last","value":-12.5}]"#;
    let (arena, rows, total) = backing(raw, 2);
    let data = Table {
        arena: &arena,
        rows: &rows,
        raw,
        total,
    };
    assert_eq!((total, rows.len(), total - rows.len()), (3, 2, 1));
    assert_eq!(data.text(rows[0].name.clone()), "quote\"\\\n雪");
    assert_eq!(data.text(rows[0].step.clone()), "s.α");
    assert_eq!(&raw[rows[0].value.clone()], "1.0000000000000002");
    assert_eq!((rows[0].seq, rows[0].iter), (u32::MAX, Some(u32::MAX)));
    assert_eq!(
        (&raw[rows[1].value.clone()], rows[1].seq, rows[1].iter),
        ("0", 0, None)
    );
    assert_eq!(data.text(rows[1].name.clone()), "");
    assert_eq!(data.text(rows[1].step.clone()), "");
    let raw = format!(
        r#"[{{"step":"{}","seq":0,"iter":null,"name":"{}","value":0}}]"#,
        "s".repeat(20000),
        "雪".repeat(10000)
    );
    let (arena, rows, total) = backing(&raw, 1);
    let data = Table {
        arena: &arena,
        rows: &rows,
        raw: &raw,
        total,
    };
    assert_eq!(data.text(rows[0].step.clone()), "s".repeat(20000));
    assert_eq!(data.text(rows[0].name.clone()), "雪".repeat(10000));
    assert_eq!(backing("[]", 0).2, 0);
    assert_eq!(backing(&raw, 0).2, 1);
}
#[test]
fn malformed_direct_inputs_refuse_without_panicking() {
    for raw in [
        "null",
        "{}",
        "[",
        "[[]]",
        "[\"wrong\"]",
        r#"[{"step":"s","seq":0,"name":"m","value":0}]"#,
        r#"[{"step":"s","seq":-1,"iter":null,"name":"m","value":0}]"#,
        r#"[{"step":"s","seq":4294967296,"iter":null,"name":"m","value":0}]"#,
        r#"[{"step":"s","seq":0,"iter":null,"name":"m","value":-0.0}]"#,
        r#"[{"step":"s","seq":0,"iter":null,"name":"m","value":1e9999}]"#,
        r#"[{"step":"s","seq":0,"seq":1,"iter":null,"name":"m","value":0}]"#,
    ] {
        let mut arena = vec![0; raw.len()];
        assert!(
            parse(raw, &mut arena, &mut Vec::with_capacity(2)).is_err(),
            "accepted {raw}"
        );
    }
    let raw = r#"[{"step":"s","seq":0,"iter":null,"name":"m","value":0}]"#;
    assert!(parse(raw, &mut [], &mut Vec::with_capacity(1)).is_err());
    assert!(scratch_bytes(usize::MAX).is_none());
    assert!(Layout::array::<Row>(usize::MAX).is_err());
}
#[test]
fn parser_scratch_allocation_certificate() {
    for count in [1, 7, 8, 9, 1023, 1024, 1025, 16383, 16384, 16385, 131_073] {
        for mode in 0..4 {
            let raw = match mode {
                0 => format!(
                    r#"[{{"step":"{}","seq":0,"iter":null,"name":"{}","value":0}}]"#,
                    r"\u0000".repeat(count),
                    r"\u96ea".repeat(count)
                ),
                1 => format!(
                    r#"[{{"step":"s","seq":0,"iter":null,"name":"m","value":0,"{}":0}}]"#,
                    "\u{0085}".repeat(count)
                ),
                2 => format!(
                    r#"[{{"step":"{}","seq":"{}","iter":null,"name":"m","value":0}}]"#,
                    r"\u0000".repeat(count),
                    "\u{0085}".repeat(count)
                ),
                _ => format!(
                    "[{}0{}]",
                    "[".repeat(count.min(256)),
                    "]".repeat(count.min(256))
                ),
            };
            let mut arena = vec![0; raw.len()];
            let mut rows = Vec::with_capacity(1);
            let (ok, measured) =
                sc_alloc_probe::measure_peak(|| match parse(&raw, &mut arena, &mut rows) {
                    Ok(_) => true,
                    Err(error) => {
                        drop(error);
                        false
                    }
                });
            assert_eq!(ok, mode == 0);
            assert!(measured.valid, "mode={mode} count={count}: {measured:?}");
            assert_eq!(measured.live_bytes, 0);
            assert!(
                measured.peak_bytes <= scratch_bytes(raw.len()).unwrap(),
                "mode={mode} P={} {measured:?}",
                raw.len()
            );
            eprintln!(
                "metrics parser mode={mode} count={count} P={} peak={} live={}",
                raw.len(),
                measured.peak_bytes,
                measured.live_bytes
            );
        }
    }
}
#[test]
fn excerpts_bound_scalar_work_escape_controls_and_keep_short_tokens() {
    assert_eq!(
        paint::excerpt("1.0000000000000002", 24).text,
        "1.0000000000000002"
    );
    assert_eq!(paint::excerpt("0", 24).text, "0");
    assert_eq!(paint::excerpt("", 0).text, "");
    assert_eq!(
        paint::excerpt("雪\n\t\u{202e}\u{0085}\"", 6).text,
        "雪\\n\\t\\u{202e}\\u{85}\""
    );
    let source = format!("雪{}", "\u{0301}".repeat(100_000));
    let shown = paint::excerpt(&source, 3);
    assert_eq!(shown.scalars, 3);
    assert!(shown.elided);
    assert_eq!(shown.text, "雪\u{0301}\u{0301}…");
    assert!(shown.text.len() <= 3 * 10 + 3);
    assert_eq!(paint::excerpt(&source, 0).text, "…");
    for (width, advance) in [
        (0.0, 8.0),
        (-1.0, 8.0),
        (f32::NAN, 8.0),
        (100.0, 0.0),
        (100.0, f32::INFINITY),
        (f32::MAX, f32::MIN_POSITIVE),
    ] {
        assert_eq!(paint::scalar_budget(width, advance), None);
    }
    assert_eq!(paint::scalar_budget(80.0, 8.0), Some(10));
}

#[test]
#[allow(
    clippy::disallowed_methods,
    reason = "test-only frame timing at a fixed viewport"
)]
fn production_table_visible_rows_and_text_work_stay_bounded() {
    for dark in [false, true] {
        for width in [360.0, 1440.0] {
            let mut normal_submitted = None;
            for large in [false, true] {
                let field = if large {
                    "\u{0301}".repeat(140_000)
                } else {
                    "source".into()
                };
                let token = if large {
                    format!("0.{}", "0".repeat(140_000))
                } else {
                    "1.0000000000000002".into()
                };
                let mut all = vec![format!(
                    r#"{{"name":"{field}","step":"{field}","seq":0,"iter":null,"value":{token}}}"#
                )];
                all.extend((1..256).map(|i| {
                    format!(r#"{{"name":"hidden{i}","step":"s","seq":{i},"iter":null,"value":0}}"#)
                }));
                let raw = format!("[{}]", all.join(","));
                let (arena, rows, total) = backing(&raw, 256);
                let data = Table {
                    arena: &arena,
                    rows: &rows,
                    raw: &raw,
                    total,
                };
                let ctx = egui::Context::default();
                ctx.set_visuals(if dark {
                    egui::Visuals::dark()
                } else {
                    egui::Visuals::light()
                });
                for frame in 0..3 {
                    let started = std::time::Instant::now();
                    let mut stats = paint::PaintStats::default();
                    let mut output = ctx.run_ui(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(width, 700.0),
                            )),
                            ..Default::default()
                        },
                        |ui| {
                            stats = paint::table(ui, &data);
                        },
                    );
                    let elapsed = started.elapsed();
                    assert!(stats.visible.end < rows.len(), "all rows constructed");
                    assert!(stats.source_scalars < 10000);
                    assert!(stats.submitted_bytes < 20000, "whole field reached egui");
                    for shape in &output.shapes {
                        if let egui::Shape::Text(text) = &shape.shape {
                            assert!(
                                text.galley.job.text.len() <= stats.submitted_bytes.max(9),
                                "full source submitted to egui"
                            );
                        }
                    }
                    if large {
                        assert!(stats.elided_cells >= 3);
                    }
                    if large {
                        assert!(stats.source_scalars <= normal_submitted.unwrap() + 200);
                    } else {
                        normal_submitted = Some(stats.source_scalars);
                    }
                    eprintln!(
                        "metrics paint dark={dark} width={width} P={} rows={total} large={large} frame={frame} visible={:?} submitted={} scalars={} elapsed={elapsed:?}",
                        raw.len(),
                        stats.visible,
                        stats.submitted_bytes,
                        stats.source_scalars
                    );
                    output.textures_delta.clear();
                }
                assert_eq!(data.text(rows[0].name.clone()), field);
                assert_eq!(&raw[rows[0].value.clone()], token);
            }
        }
    }
}

pub(crate) fn admission(client: &Client, raw: &str) {
    let baseline = client.retained_bytes();
    let limit = usize::try_from(client.negotiated_limits().unwrap().page_client_request).unwrap();
    let retained = Layout::array::<Row>(limit).unwrap().size() + raw.len();
    let required = retained + scratch_bytes(raw.len()).unwrap();
    let available = client.negotiated_limits().unwrap().cache_bytes - baseline;
    let blocker = client
        .reserve_caller_bytes(available - u64::try_from(required - 1).unwrap())
        .unwrap();
    let held = client.retained_bytes();
    let mut refused = State::Pending;
    refused.project(client, Some(raw));
    assert!(matches!(refused, State::Unavailable));
    assert_eq!(
        client.retained_bytes(),
        held,
        "partial projection survived refusal"
    );
    drop(blocker);
    refused.project(client, Some(raw));
    assert!(
        matches!(refused, State::Unavailable),
        "projection retried after refusal"
    );
    let ((), measured) = sc_alloc_probe::measure_peak(|| {
        let mut state = State::Pending;
        state.project(client, Some(raw));
        let State::Available(projection) = &state else {
            panic!("admitted projection")
        };
        assert_eq!(projection.rows.capacity(), limit);
        assert_eq!(
            client.retained_bytes() - baseline,
            u64::try_from(retained).unwrap(),
            "backing credit was refunded early"
        );
        assert_eq!(
            sc_alloc_probe::current_live_bytes(),
            Some(retained),
            "unexpected retained projection allocation"
        );
        state.project(client, Some("malformed second input must never be parsed"));
        assert!(matches!(state, State::Available(_)));
        drop(state);
        assert_eq!(
            client.retained_bytes(),
            baseline,
            "final owner failed to refund"
        );
    });
    assert!(measured.valid, "{measured:?}");
    assert_eq!(measured.live_bytes, 0);
    assert!(measured.peak_bytes <= required, "{measured:?}");
    eprintln!(
        "metrics admission P={} row={} retained={retained} scratch={} peak={} live={}",
        raw.len(),
        std::mem::size_of::<Row>(),
        scratch_bytes(raw.len()).unwrap(),
        measured.peak_bytes,
        measured.live_bytes
    );
}

#[test]
#[allow(
    clippy::disallowed_methods,
    reason = "isolated actual frame timing and allocation evidence"
)]
fn production_table_cold_warm_scroll_and_requested_backing() {
    let source = "x".repeat(1800);
    let raw = format!(
        "[{}]",
        (0..256)
            .map(|i| format!(
                r#"{{"step":"{source}","seq":{i},"iter":null,"name":"row{i}{source}","value":0}}"#
            ))
            .collect::<Vec<_>>()
            .join(",")
    );
    let (arena, rows, total) = backing(&raw, 256);
    let data = Table {
        arena: &arena,
        rows: &rows,
        raw: &raw,
        total,
    };
    let mut frames = [None; 6];
    {
        let ctx = egui::Context::default();
        for (frame, record) in frames.iter_mut().enumerate() {
            crate::ALLOC.reset();
            let start = std::time::Instant::now();
            let mut stats = paint::PaintStats::default();
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(900.0, 700.0),
                    )),
                    events: vec![egui::Event::PointerMoved(egui::pos2(100.0, 100.0))],
                    ..Default::default()
                },
                |ui| {
                    if frame == 3 {
                        ui.input_mut(|input| input.smooth_scroll_delta.y = -100_000.0);
                    }
                    stats = paint::table(ui, &data);
                },
            );
            let elapsed = start.elapsed();
            if frame < 3 {
                assert_eq!(stats.visible.start, 0);
            } else if frame > 3 {
                assert_eq!(stats.visible.end, 256);
                assert!(stats.visible.start > 0);
            }
            assert!(stats.visible.len() < 40);
            assert!(stats.submitted_bytes < 20000);
            *record = Some((
                stats.visible.start,
                stats.visible.end,
                stats.submitted_bytes,
                stats.source_scalars,
                elapsed,
                crate::ALLOC.total(),
            ));
            output.textures_delta.clear();
        }
        drop(ctx);
    }
    for (frame, record) in frames.into_iter().enumerate() {
        eprintln!(
            "metrics scroll frame={frame} viewport=900x700 P={} rows={total} evidence=(first,end,submitted,scalars,elapsed,total_requested) {record:?}",
            raw.len()
        );
    }
}

#[test]
fn bounded_excerpt_and_egui_input_copy_allocations() {
    let source = "\u{202e}\u{0085}\n雪".repeat(100_000);
    let budget = paint::scalar_budget(192.0, 8.0).unwrap();
    let maximum = budget * 10 + 3;
    let arc = Layout::new::<[usize; 2]>()
        .extend(Layout::new::<egui::RichText>())
        .unwrap()
        .0
        .pad_to_align()
        .size();
    let ((), measured) = sc_alloc_probe::measure_peak(|| {
        let (widget, displayed) = paint::input(&source, budget, &egui::FontId::monospace(12.0));
        assert_eq!(displayed.scalars, budget);
        assert!(displayed.elided);
        assert!(displayed.text.len() <= maximum);
        assert!(
            widget.text() == displayed.text,
            "full source bypassed the excerpt at the production egui input"
        );
        drop(widget);
        drop(displayed);
    });
    assert!(measured.valid, "{measured:?}");
    assert_eq!(measured.live_bytes, 0);
    assert!(measured.peak_bytes <= 3 * maximum + arc + 8, "{measured:?}");
    eprintln!(
        "metrics excerpt source={} scalar_budget={budget} max_output={maximum} RichTextArc={arc} peak={} live={}",
        source.len(),
        measured.peak_bytes,
        measured.live_bytes
    );
}
