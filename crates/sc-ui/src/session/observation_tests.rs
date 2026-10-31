use super::*;
use std::time::{Duration, Instant};

fn input(name: &str) -> PathBuf {
    std::env::var_os(name)
        .unwrap_or_else(|| panic!("explicit {name} required"))
        .into()
}

#[test]
#[ignore = "requires explicit SC_UI_LIVE_CHECKPOINT and matching SC_UI_LIVE_SC"]
fn observation_current_identity_finality_and_bank_transactions() {
    crate::with_local_shutdown(|workers| {
        let mut session = Session::open_tracked(
            input("SC_UI_LIVE_CHECKPOINT"),
            Some(input("SC_UI_LIVE_SC")),
            &workers,
        )
        .unwrap();
        live_tests::await_session(&mut session, Session::ready);
        let client = session.client.as_ref().unwrap();
        crate::events::semantics::current_summary(client);
        crate::events::semantics::finality_and_identity(client);
        crate::events::semantics::gaps_and_eviction(client);
        crate::events::semantics::duplicate_previews_preserve_receipt_availability(client);
        crate::events::semantics::allocation_and_admission(client);
        crate::events::semantics::errors_and_routing(client);
        maximum_page_paint(&mut session);
    });
}

fn maximum_page_paint(session: &mut Session) {
    use sc_craft_adapter::docking::{Panel, PanelContent};
    for distinct in [false, true] {
        let before = session.client.as_ref().unwrap().retained_bytes();
        let (attachment, capacity, string) = crate::events::semantics::maximal_attachment(
            session.client.as_ref().unwrap(),
            distinct,
        );
        let original = std::mem::replace(&mut session.events, attachment);
        let mut model = crate::model::Model::default();
        for width in [900.0, 1440.0] {
            for dark in [true, false] {
                let ctx = egui::Context::default();
                ctx.set_visuals(if dark {
                    egui::Visuals::dark()
                } else {
                    egui::Visuals::light()
                });
                for frame in 0..3 {
                    let started = Instant::now();
                    let mut output = ctx.run_ui(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(width, 700.0),
                            )),
                            ..Default::default()
                        },
                        |ui| {
                            crate::panels::Panels {
                                model: &mut model,
                                diagnostics: &[],
                                local: Some(session),
                            }
                            .body(ui, &Panel::Diagnostics);
                        },
                    );
                    let elapsed = started.elapsed();
                    output.textures_delta.clear();
                    assert!(output.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.job.text == "s".repeat(string))));
                    eprintln!(
                        "test-only maximal legal page production Diagnostics paint distinct={distinct} N={capacity} S={string} width={width} height=700 dark={dark} frame={frame} elapsed={elapsed:?} shapes={}",
                        output.shapes.len()
                    );
                }
            }
        }
        drop(std::mem::replace(&mut session.events, original));
        assert_eq!(session.client.as_ref().unwrap().retained_bytes(), before);
    }
}

#[test]
#[ignore = "requires explicit SC_UI_LIVE_CHECKPOINT and matching SC_UI_LIVE_SC"]
fn observation_poll_survives_pause_expiry_and_hidden_panel() {
    crate::with_local_shutdown(|workers| {
        let mut session = Session::open_tracked(
            input("SC_UI_LIVE_CHECKPOINT"),
            Some(input("SC_UI_LIVE_SC")),
            &workers,
        )
        .unwrap();
        live_tests::await_session(&mut session, |s| s.ready() && s.events.ready());
        let before = session.events.after();
        let key = session.displayed_key();
        let scene = session.scene.as_ref().unwrap().records().to_vec();
        let die = session.die;
        let selected = session.inspection.selected.clone();
        let now = Instant::now() + Duration::from_secs(1);
        session.events.drive(session.client.as_mut().unwrap(), now);
        let pending = session.events.pending().expect("one observation query");
        assert_eq!(pending.query.after, before);
        session.events.drive(
            session.client.as_mut().unwrap(),
            now + Duration::from_millis(1),
        );
        assert_eq!(session.events.pending(), Some(pending));
        session.live.continuous = false;
        session.live.expired = true;
        let deadline = Instant::now() + Duration::from_secs(10);
        while session.events.pending().is_some() {
            session.poll();
            assert!(
                Instant::now() < deadline,
                "observation failed while paused/expired"
            );
            std::thread::yield_now();
        }
        assert_eq!(session.displayed_key(), key);
        assert_eq!(session.scene.as_ref().unwrap().records(), scene);
        assert_eq!(session.die, die);
        assert_eq!(session.inspection.selected, selected);
        assert!(!session.disconnected);
        session.events.drive(
            session.client.as_mut().unwrap(),
            now + Duration::from_millis(session.limits.refresh_ms - 1),
        );
        assert!(
            session.events.pending().is_none(),
            "query was not cadence limited"
        );
        session.events.drive(
            session.client.as_mut().unwrap(),
            now + Duration::from_millis(session.limits.refresh_ms),
        );
        assert!(
            session.events.pending().is_some(),
            "paused/expired state suppressed the next query"
        );
        while session.events.pending().is_some() {
            session.poll();
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        crate::events::semantics::make_due(&mut session.events);
        session.poll();
        assert!(
            session.events.pending().is_some(),
            "Session poll suppressed observations while paused/expired/hidden"
        );
    });
}

#[test]
#[ignore = "requires explicit SC_UI_LIVE_CHECKPOINT and matching SC_UI_LIVE_SC"]
fn observation_reply_cannot_change_geometry_or_console() {
    use crate::console::{Attachment, Presentation};
    use egui::TextBuffer as _;
    crate::with_local_shutdown(|workers| {
        let mut session = Session::open_tracked(
            input("SC_UI_LIVE_CHECKPOINT"),
            Some(input("SC_UI_LIVE_SC")),
            &workers,
        )
        .unwrap();
        live_tests::await_session(&mut session, Session::ready);
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            session.attach_console(&workers);
            session.poll();
            if matches!(&session.console,Attachment::Ready(console) if console.available()) {
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        let Attachment::Ready(console) = &mut session.console else {
            panic!("Console")
        };
        console.editor.replace_with("db stats");
        session.run_console_line();
        loop {
            session.poll();
            if matches!(&session.console,Attachment::Ready(console) if !console.occupied()&&matches!(console.presentation,Presentation::Terminal{..}))
            {
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        let Attachment::Ready(console) = &mut session.console else {
            panic!("Console")
        };
        let Presentation::Terminal {
            result,
            identity,
            request,
            ..
        } = &console.presentation
        else {
            panic!("actual terminal")
        };
        let terminal = (result.raw_report().to_owned(), *identity, *request);
        console.editor.replace_with("preserve active input α");
        let session_id = session.observed_status().unwrap().session;
        crate::events::semantics::actual_raw_owner_overlap(
            session.client.as_mut().unwrap(),
            session_id,
        );
        let scene = session.scene.as_ref().unwrap().records().to_vec();
        let key = session.displayed_key();
        let die = session.die;
        let selected = session.inspection.selected.clone();
        let status = session.status.clone();
        let (request, reply) = crate::events::semantics::queued_fixture(
            session.client.as_ref().unwrap(),
            &mut session.events,
        );
        assert!(session.route_observations(RequestId(request.0 - 1), Ok(reply.clone())));
        assert_eq!(session.events.after(), 0, "unowned reply changed cursor");
        assert_eq!(session.events.pending().unwrap().request, request);
        session.display = None;
        session.live.expired = true;
        assert!(session.route_observations(request, Ok(reply)));
        assert_eq!(
            session.events.after(),
            3,
            "session reply was gated by displayed geometry"
        );
        assert_eq!(session.displayed_key(), key);
        assert_eq!(session.scene.as_ref().unwrap().records(), scene);
        assert_eq!(session.die, die);
        assert_eq!(session.inspection.selected, selected);
        assert_eq!(session.status, status);
        let Attachment::Ready(console) = &session.console else {
            panic!("Console replaced")
        };
        assert_eq!(console.editor.as_str(), "preserve active input α");
        let Presentation::Terminal {
            result,
            identity,
            request,
            ..
        } = &console.presentation
        else {
            panic!("Console terminal replaced")
        };
        assert_eq!(
            (result.raw_report(), *identity, *request),
            (terminal.0.as_str(), terminal.1, terminal.2)
        );
        assert!(!session.disconnected);
    });
}
