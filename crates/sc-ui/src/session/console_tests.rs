use super::*;
use crate::console::{Attachment, Presentation};
use egui::TextBuffer as _;
use std::time::{Duration, Instant};

fn wait(session: &mut Session, workers: &crate::SessionWorkers, ready: impl Fn(&Session) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        session.poll();
        session.attach_console(workers);
        if ready(session) {
            return;
        }
        assert!(!session.disconnected, "{}", session.status);
        if Instant::now() >= deadline {
            let detail = match &session.console {
                Attachment::Ready(console) => match &console.presentation {
                    Presentation::Fixed(message) => (*message).to_owned(),
                    Presentation::LocalError { kind, .. } => {
                        format!("local {kind:?} details unavailable")
                    }
                    Presentation::Text(text) => text.as_str().to_owned(),
                    Presentation::Error(error, _) => format!("{error:?}"),
                    Presentation::Terminal { result, .. } => result.raw_report().to_owned(),
                },
                Attachment::Initializing => "initializing".into(),
                Attachment::Finishing => "finishing".into(),
                Attachment::Unavailable => "unavailable".into(),
            };
            panic!(
                "console timeout: {}; presentation: {detail}",
                session.status
            );
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}
fn console(session: &mut Session) -> &mut crate::console::Console {
    let Attachment::Ready(console) = session.console_attachment() else {
        panic!("Console did not attach")
    };
    console
}
fn available(session: &Session) -> bool {
    matches!(&session.console, Attachment::Ready(console) if console.available())
}
fn terminal(session: &Session) -> bool {
    matches!(&session.console, Attachment::Ready(console) if !console.occupied() && matches!(console.presentation, Presentation::Terminal { .. } | Presentation::Error(..)))
}
fn run(session: &mut Session, input: &str) {
    console(session).editor.replace_with(input);
    session.run_console_line();
}
fn inputs() -> (PathBuf, PathBuf, PathBuf) {
    (
        std::env::var_os("SC_UI_LIVE_CHECKPOINT")
            .expect("explicit source")
            .into(),
        std::env::var_os("SC_UI_LIVE_SC")
            .expect("explicit matching companion")
            .into(),
        std::env::var_os("SC_UI_LIVE_WORK_ROOT")
            .expect("explicit retained WORK root")
            .into(),
    )
}
fn painted_console(session: &mut Session) -> Vec<String> {
    painted_console_width(session, 900.0)
}
fn painted_console_width(session: &mut Session, width: f32) -> Vec<String> {
    painted_panel(session, width, sc_craft_adapter::docking::Panel::Console)
}
fn painted_panel(
    session: &mut Session,
    width: f32,
    panel: sc_craft_adapter::docking::Panel,
) -> Vec<String> {
    painted_panel_theme(session, width, panel, true)
}
fn painted_panel_theme(
    session: &mut Session,
    width: f32,
    panel: sc_craft_adapter::docking::Panel,
    dark: bool,
) -> Vec<String> {
    use sc_craft_adapter::docking::PanelContent as _;
    fn collect(shape: &egui::Shape, out: &mut Vec<String>) {
        match shape {
            egui::Shape::Text(text) => out.push(text.galley.job.text.clone()),
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    collect(shape, out);
                }
            }
            _ => {}
        }
    }
    let ctx = egui::Context::default();
    ctx.set_visuals(if dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    });
    let mut model = crate::model::Model::default();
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
            .body(ui, &panel);
        },
    );
    output.textures_delta.clear();
    let mut labels = vec![];
    for shape in output.shapes {
        collect(&shape.shape, &mut labels);
    }
    labels
}

#[test]
#[ignore = "requires explicit source checkpoint and matching companion"]
fn final_metrics_owned_terminal_reaches_connected_panel() {
    let (checkpoint, executable, _) = inputs();
    crate::with_local_shutdown(|workers| {
        let mut session = Session::open_tracked(checkpoint, Some(executable), &workers).unwrap();
        wait(&mut session, &workers, available);
        let key = session.displayed_key().unwrap();
        crate::console::tests::install_metrics_terminal(
            console(&mut session),
            key,
            r#"[{"value":1.0000000000000002,"name":"source.metric","iter":7,"seq":42,"step":"place.check.s1"},{"step":"zero","seq":43,"iter":null,"name":"actual.zero","value":0}]"#,
        );
        session.poll(); // The one-time projection also runs while Metrics is hidden.
        let labels = painted_panel(
            &mut session,
            1440.0,
            sc_craft_adapter::docking::Panel::Metrics,
        );
        for expected in [
            "Name",
            "Value",
            "Step",
            "Sequence",
            "Iteration",
            "source.metric",
            "1.0000000000000002",
            "place.check.s1",
            "42",
            "7",
            "actual.zero",
            "0",
            "Absent",
        ] {
            assert!(
                labels.iter().any(|text| text == expected),
                "Missing {expected:?} in {labels:?}"
            );
        }
        assert!(
            labels.iter().any(|text| text.contains("operation")
                && text.contains(":81")
                && text.contains("900")),
            "{labels:?}"
        );
        assert!(
            labels.iter().any(|text| text.contains("Rejected")),
            "{labels:?}"
        );
        for dark in [false, true] {
            for width in [360.0, 1440.0] {
                let labels = painted_panel_theme(
                    &mut session,
                    width,
                    sc_craft_adapter::docking::Panel::Metrics,
                    dark,
                );
                for expected in [
                    "Final command metrics",
                    "Name",
                    "source.metric",
                    "actual.zero",
                ] {
                    assert!(labels.iter().any(|label| label == expected), "{labels:?}");
                }
                assert!(
                    labels
                        .iter()
                        .any(|label| label.contains("Retained 2 of 2 rows · omitted 0"))
                );
            }
        }
        let Presentation::Terminal { result, .. } = &console(&mut session).presentation else {
            panic!("retained raw")
        };
        assert!(result.raw_metrics().unwrap().contains("1.0000000000000002"));
        session.disconnect();
        let labels = painted_panel(
            &mut session,
            1440.0,
            sc_craft_adapter::docking::Panel::Metrics,
        );
        assert!(
            labels
                .iter()
                .any(|label| label == "Stale result · disconnected")
        );
        assert!(labels.iter().any(|label| label == "source.metric"));
    });
}

#[test]
#[ignore = "requires explicit source checkpoint and matching companion"]
#[allow(
    clippy::too_many_lines,
    reason = "one real source Session proves final-command projection and incumbent state lifetimes"
)]
fn final_metrics_source_session_admission_and_lifetimes() {
    let (checkpoint, executable, _) = inputs();
    crate::with_local_shutdown(|workers| {
        let mut session = Session::open_tracked(checkpoint, Some(executable), &workers).unwrap();
        wait(&mut session, &workers, available);
        let key = session.displayed_key().unwrap();
        let before = session.scene.as_ref().unwrap().records().to_vec();
        let object = before
            .iter()
            .find_map(|record| record.object)
            .expect("source object");
        session.inspection.selected = vec![ObjectRef { key, object }];
        let selection = session.inspection.selected.clone();
        run(&mut session, "place.check --require report");
        wait(&mut session, &workers, terminal);
        let Attachment::Ready(actual_console) = &mut session.console else {
            panic!("Console")
        };
        let Presentation::Terminal {
            result,
            metrics: crate::metrics::State::Available(projection),
            identity,
            ..
        } = &actual_console.presentation
        else {
            panic!("actual registered command terminal")
        };
        assert_eq!(identity.expected, key);
        assert_eq!(result.outcome, sc_view::response::CommandOutcome::Accepted);
        assert_eq!(result.key, Some(key));
        let sc_view::response::CommandReportAvailability::Available { data } =
            result.decode_report().unwrap()
        else {
            panic!("source report")
        };
        let raw = result.raw_metrics().unwrap();
        let table = projection.view(raw);
        assert_eq!(table.rows.len(), data.metrics.len());
        for (row, source) in table.rows.iter().zip(&data.metrics) {
            assert_eq!(table.text(row.step.clone()), source.step);
            assert_eq!(table.text(row.name.clone()), source.name);
            assert_eq!((row.seq, row.iter), (source.seq, source.iter));
            assert_eq!(
                serde_json::from_str::<f64>(&raw[row.value.clone()]).unwrap(),
                source.value
            );
        }
        assert!(
            data.metrics
                .iter()
                .any(|metric| metric.name == "place.hpwl.dbu")
        );
        crate::metrics::tests::admission(session.client.as_ref().unwrap(), raw);
        session.live.continuous = false;
        session.live.expired = true;
        crate::console::tests::install_metrics_terminal(console(&mut session), key, "[]");
        session.poll();
        assert!(!session.live.continuous && session.live.expired);
        assert_eq!(session.displayed_key(), Some(key));
        assert_eq!(session.scene.as_ref().unwrap().records(), before);
        assert_eq!(session.inspection.selected, selection);
        session.live.expired = false;
        session.live.continuous = true;
        let labels = painted_panel(
            &mut session,
            1440.0,
            sc_craft_adapter::docking::Panel::Metrics,
        );
        assert!(
            labels
                .iter()
                .any(|label| label == "Command completed with no metrics.")
        );
        let raw = crate::console::tests::metrics_report_terminal(
            key,
            r#"{"availability":"unavailable","reason":"resource_exhausted"}"#,
        );
        crate::console::tests::install_terminal(console(&mut session), key, raw);
        session.poll();
        let labels = painted_panel(
            &mut session,
            1440.0,
            sc_craft_adapter::docking::Panel::Metrics,
        );
        assert!(
            labels
                .iter()
                .any(|label| label == "Command report unavailable. See the Console result.")
        );
        console(&mut session).presentation = Presentation::Fixed("help");
        let labels = painted_panel(
            &mut session,
            1440.0,
            sc_craft_adapter::docking::Panel::Metrics,
        );
        assert!(labels.iter().any(|label|label=="No completed command metrics in the current Console result."));
        let Attachment::Ready(console) = &mut session.console else {
            panic!("Console")
        };
        crate::console::tests::metrics_lifetimes(console, session.client.as_mut().unwrap(), key);
        assert_eq!(session.displayed_key(), Some(key));
        assert_eq!(session.scene.as_ref().unwrap().records(), before);
        assert_eq!(session.inspection.selected, selection);
    });
}

#[test]
#[ignore = "requires SC_UI_LIVE_CHECKPOINT, SC_UI_LIVE_SC and persistent SC_UI_LIVE_WORK_ROOT"]
fn console_checkpoint_query_and_mutation_use_real_server() {
    let (checkpoint, executable, _) = inputs();
    let bytes = std::fs::read(&checkpoint).unwrap();
    crate::with_local_shutdown(|workers| {
        let mut session =
            Session::open_tracked(checkpoint.clone(), Some(executable), &workers).unwrap();
        wait(&mut session, &workers, available);
        let old = session.displayed_key().unwrap();
        let scene = session.scene.clone().unwrap();
        run(&mut session, "db stats");
        wait(&mut session, &workers, terminal);
        let Presentation::Terminal {
            result,
            identity,
            request,
            ..
        } = &console(&mut session).presentation
        else {
            panic!("query returned no engine terminal")
        };
        assert_eq!(identity.expected, old);
        assert!(request.0 > 1);
        assert_eq!(result.outcome, sc_view::response::CommandOutcome::Accepted);
        assert_eq!(
            result.raw_report(),
            "{\"availability\":\"available\",\"data\":{\"output\":{\"epoch\":0,\"modules\":1,\"insts\":20,\"nets\":26,\"pins\":132},\"diagnostics\":[],\"metrics\":[]}}"
        );
        run(&mut session, "place.global --init center");
        wait(&mut session, &workers, terminal);
        let Presentation::Error(error, correlation) = &console(&mut session).presentation else {
            panic!("checkpoint mutation did not return charged ReadOnly")
        };
        assert_eq!(error.kind.code(), -32006);
        assert_eq!(correlation.as_ref().unwrap().0.expected, old);
        assert!(correlation.as_ref().unwrap().1.0 > 1);
        assert_eq!(
            error.message,
            "checkpoint commands require Query classification"
        );
        let retained = error.clone();
        let labels = painted_console(&mut session);
        assert!(
            labels
                .iter()
                .any(|label| label == "Server ReadOnly (-32006)")
        );
        assert!(
            labels
                .iter()
                .any(|label| label == "checkpoint commands require Query classification")
        );
        assert!(labels.iter().any(|label|label.starts_with("operation ")&&label.contains("expected: ViewKey")));
        let before = session.client.as_ref().unwrap().retained_bytes();
        console(&mut session).presentation = Presentation::Fixed("test dropped presentation");
        assert_eq!(
            session.client.as_ref().unwrap().retained_bytes(),
            before,
            "last real error handle still owns its credit"
        );
        drop(retained);
        assert!(session.client.as_ref().unwrap().retained_bytes() < before);
        let missing = std::env::var_os("SC_UI_LIVE_WORK_ROOT")
            .map(PathBuf::from)
            .unwrap()
            .join(format!(
                "console-missing-parent-{}/out.def",
                std::process::id()
            ));
        assert!(!missing.parent().unwrap().exists());
        run(
            &mut session,
            &format!(
                "io.write_def --out '{}' --def-version 5.8",
                missing.display()
            ),
        );
        wait(&mut session, &workers, terminal);
        let Presentation::Terminal { result, .. } = &console(&mut session).presentation else {
            panic!("rejected Query missing real terminal")
        };
        assert_eq!(result.outcome, sc_view::response::CommandOutcome::Rejected);
        let report: serde_json::Value = serde_json::from_str(result.raw_report()).unwrap();
        assert_eq!(report["data"]["diagnostics"][0]["code"], "IO0002");
        assert_eq!(
            report["data"]["diagnostics"][0]["message"],
            format!(
                "cannot write {}: {}",
                missing.display(),
                std::io::Error::from_raw_os_error(2)
            )
        );
        assert_eq!(session.displayed_key(), Some(old));
        assert_eq!(session.scene.as_ref().unwrap().records(), scene.records());
        assert!(session.inspection_available());
        assert!(!session.disconnected);
    });
    assert_eq!(std::fs::read(checkpoint).unwrap(), bytes);
}

#[test]
#[ignore = "requires SC_UI_LIVE_CHECKPOINT, SC_UI_LIVE_SC and persistent SC_UI_LIVE_WORK_ROOT"]
fn console_live_acceptance_uses_u4_refresh() {
    let (checkpoint, executable, root) = inputs();
    let bytes = std::fs::read(&checkpoint).unwrap();
    let work = root.join(format!("console-live-{}", std::process::id()));
    assert!(!work.exists());
    crate::with_local_shutdown(|workers| {
        let mut session = Session::open_configured(
            LocalOpenOptions {
                checkpoint: checkpoint.clone(),
                executable: Some(executable),
                mode: LocalMode::Live {
                    command_run: work.clone(),
                },
                limits: LimitConfig::default(),
            },
            Some(&workers),
        )
        .unwrap();
        wait(&mut session, &workers, available);
        let old = session.displayed_key().unwrap();
        let scene = session.scene.clone().unwrap();
        session.set_continuous_update(false);
        let paused_acquires = session.refresh_counts().0;
        run(&mut session, "place.global --init center");
        wait(&mut session, &workers, terminal);
        let Presentation::Terminal {
            result, identity, ..
        } = &console(&mut session).presentation
        else {
            panic!("live placement missing terminal")
        };
        assert_eq!(result.outcome, sc_view::response::CommandOutcome::Accepted);
        assert_eq!(identity.expected, old);
        let accepted = result.key.unwrap();
        assert_ne!(accepted, old);
        wait(&mut session, &workers, |session| {
            session.observed_status().and_then(|status| status.key) == Some(accepted)
        });
        assert!(
            !session.continuous_update(),
            "Console terminal overrode pause"
        );
        assert_eq!(
            session.refresh_counts().0,
            paused_acquires,
            "Console terminal started a paused display acquisition"
        );
        assert_eq!(session.displayed_key(), Some(old));
        assert_eq!(session.scene.as_ref().unwrap().records(), scene.records());
        session.set_continuous_update(true);
        wait(&mut session, &workers, |session| {
            session.displayed_key() == Some(accepted)
        });
        assert!(
            scene
                .records()
                .iter()
                .filter(|record| record.layer == LayerKind::Instances)
                .any(|old_record| session
                    .scene
                    .as_ref()
                    .unwrap()
                    .records()
                    .iter()
                    .any(|record| record.object == old_record.object
                        && record.coordinates != old_record.coordinates))
        );
        let object = scene
            .records()
            .iter()
            .find(|record| record.layer == LayerKind::Instances)
            .unwrap()
            .object
            .unwrap();
        session.select(vec![ObjectRef { key: old, object }]);
        assert_eq!(session.inspection.selected, [] as [sc_view::ObjectRef; 0]);
        session.select(vec![ObjectRef {
            key: accepted,
            object,
        }]);
        wait(&mut session, &workers, |session| {
            session.inspection.properties.is_some()
        });
        assert_eq!(
            session.inspection.properties.as_ref().unwrap().key,
            accepted
        );
    });
    assert!(work.join("checkpoints").is_dir());
    assert_eq!(std::fs::read(checkpoint).unwrap(), bytes);
}

#[test]
#[ignore = "requires SC_UI_LIVE_CHECKPOINT, SC_UI_LIVE_SC and persistent SC_UI_LIVE_WORK_ROOT"]
fn console_parse_during_display_change_never_retargets() {
    let (checkpoint, executable, _) = inputs();
    crate::with_local_shutdown(|workers| {
        let mut session = Session::open_tracked(checkpoint, Some(executable), &workers).unwrap();
        wait(&mut session, &workers, available);
        let expected = session.displayed_key().unwrap();
        let gate = crate::console::tests::hold(console(&mut session), false);
        run(&mut session, "db.stats");
        gate.wait_entered();
        let identity = console(&mut session).last_identity.unwrap();
        assert_eq!(identity.expected, expected);
        let start = Instant::now();
        run(&mut session, "commands");
        assert!(start.elapsed() < Duration::from_millis(50));
        assert!(matches!(
            &console(&mut session).presentation,
            Presentation::LocalError {
                kind: sc_view::error::ErrorKind::Busy,
                ..
            }
        ));
        session.display.as_mut().unwrap().generation += 1;
        session.poll();
        assert!(!session.inspection_available());
        assert!(!session.disconnected);
        gate.release();
        wait(
            &mut session,
            &workers,
            |session| matches!(&session.console, Attachment::Ready(console) if !console.occupied()),
        );
        assert!(
            matches!(&console(&mut session).presentation, Presentation::Fixed(message) if message.contains("No command was submitted"))
        );
        assert_eq!(session.displayed_key(), Some(expected));
        console(&mut session).editor.replace_with("");
        session.run_console_line();
        assert!(
            matches!(&console(&mut session).presentation,Presentation::Fixed(message) if message.contains("No command was submitted")),
            "an empty line changed the canceled presentation on a stale display"
        );
    });
}

#[test]
#[ignore = "requires SC_UI_LIVE_CHECKPOINT, SC_UI_LIVE_SC and persistent SC_UI_LIVE_WORK_ROOT"]
fn console_worker_failure_is_fixed_unavailable_and_owned() {
    let (checkpoint, executable, _) = inputs();
    crate::with_local_shutdown(|workers| {
        let mut session = Session::open_tracked(checkpoint, Some(executable), &workers).unwrap();
        wait(&mut session, &workers, available);
        let gate = crate::console::tests::hold(console(&mut session), true);
        run(&mut session, "db.stats");
        gate.wait_entered();
        let held = session.client.as_ref().unwrap().retained_bytes();
        assert!(held > 2 * 1_048_576);
        gate.release();
        wait(
            &mut session,
            &workers,
            |session| matches!(&session.console, Attachment::Ready(console) if !console.available() && !console.occupied()),
        );
        assert!(
            matches!(&console(&mut session).presentation, Presentation::Fixed(message) if message.contains("Console parser unavailable"))
        );
        assert!(session.client.as_ref().unwrap().retained_bytes() < held);
        assert!(session.inspection_available());
        assert!(!session.disconnected);
    });
}

#[test]
#[ignore = "requires SC_UI_LIVE_CHECKPOINT, SC_UI_LIVE_SC and persistent SC_UI_LIVE_WORK_ROOT"]
fn console_retiring_parser_retains_exact_input_completion_credit() {
    let (checkpoint, executable, _) = inputs();
    crate::with_local_shutdown(|workers| {
        let mut session = Session::open_tracked(checkpoint, Some(executable), &workers).unwrap();
        wait(&mut session, &workers, available);
        let editor_credit = crate::console::tests::retention_bytes(console(&mut session));
        let gate = crate::console::tests::hold(console(&mut session), false);
        let before = session.client.as_ref().unwrap().retained_bytes();
        run(&mut session, "db.stats");
        gate.wait_entered();
        let identity = console(&mut session).last_identity.unwrap();
        let held = session.client.as_ref().unwrap().retained_bytes();
        assert_eq!(
            held - before,
            2 * 1_048_576,
            "replacement editor plus completion must overlap the moved input"
        );
        let old = std::mem::replace(&mut session.console, Attachment::Initializing);
        drop(old);
        let retiring = session.client.as_ref().unwrap().retained_bytes();
        assert_eq!(
            held - retiring,
            1_048_576 + editor_credit,
            "only actual dropped editor/toolkit owners may refund"
        );
        for _ in 0..10 {
            session.attach_console(&workers);
            assert!(matches!(session.console, Attachment::Finishing));
            assert!(!workers.console_start_ready());
            assert_eq!(session.client.as_ref().unwrap().retained_bytes(), retiring);
        }
        gate.release();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !workers.console_start_ready() {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        wait(&mut session, &workers, available);
        run(&mut session, "help");
        wait(
            &mut session,
            &workers,
            |session| matches!(&session.console,Attachment::Ready(console) if !console.occupied()),
        );
        let replacement = console(&mut session).last_identity.unwrap();
        assert_ne!(replacement.incarnation, identity.incarnation);
        assert_eq!(replacement.expected, identity.expected);
        assert_eq!(replacement.operation, 1);
    });
}

#[test]
#[ignore = "requires SC_UI_LIVE_CHECKPOINT, SC_UI_LIVE_SC and persistent SC_UI_LIVE_WORK_ROOT"]
#[allow(
    clippy::too_many_lines,
    reason = "one actual widget sequence covers Enter, pointer Run, UTF-8 and toolkit owner release"
)]
fn console_panel_enter_and_run_preserve_focus_and_release_toolkit_state() {
    use sc_craft_adapter::docking::{Panel, PanelContent as _};
    fn find(shape: &egui::Shape) -> Option<egui::Pos2> {
        match shape {
            egui::Shape::Text(text) if text.galley.job.text == "Run" => {
                Some(text.pos + egui::vec2(8.0, 6.0))
            }
            egui::Shape::Vec(shapes) => shapes.iter().find_map(find),
            _ => None,
        }
    }
    let (checkpoint, executable, _) = inputs();
    crate::with_local_shutdown(|workers| {
        let mut session = Session::open_tracked(checkpoint, Some(executable), &workers).unwrap();
        wait(&mut session, &workers, available);
        let ctx = egui::Context::default();
        let mut model = crate::model::Model::default();
        let frame = |session: &mut Session, model: &mut crate::model::Model, events| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(900.0, 700.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    crate::panels::Panels {
                        model,
                        diagnostics: &[],
                        local: Some(session),
                    }
                    .body(ui, &Panel::Console);
                },
            );
            output.textures_delta.clear();
            output
        };
        let id = console(&mut session).editor_state_id(&ctx);
        ctx.memory_mut(|memory| memory.request_focus(id));
        frame(
            &mut session,
            &mut model,
            vec![egui::Event::Text("help".into())],
        );
        assert_eq!(console(&mut session).editor.as_str(), "help");
        frame(
            &mut session,
            &mut model,
            vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(console(&mut session).occupied());
        assert_eq!(ctx.memory(egui::Memory::focused), Some(id));
        wait(
            &mut session,
            &workers,
            |session| matches!(&session.console,Attachment::Ready(console) if !console.occupied()),
        );
        assert!(
            matches!(&console(&mut session).presentation,Presentation::Text(text) if text.as_str().contains("commands [PREFIX]"))
        );
        let output = frame(
            &mut session,
            &mut model,
            vec![egui::Event::Text("commands db".into())],
        );
        let button = output
            .shapes
            .iter()
            .find_map(|shape| find(&shape.shape))
            .unwrap();
        for pressed in [true, false] {
            frame(
                &mut session,
                &mut model,
                vec![
                    egui::Event::PointerMoved(button),
                    egui::Event::PointerButton {
                        pos: button,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
        assert!(console(&mut session).occupied());
        assert_eq!(ctx.memory(egui::Memory::focused), Some(id));
        wait(
            &mut session,
            &workers,
            |session| matches!(&session.console,Attachment::Ready(console) if !console.occupied()),
        );
        assert!(
            matches!(&console(&mut session).presentation,Presentation::Text(text) if text.as_str().contains("db.stats"))
        );
        frame(
            &mut session,
            &mut model,
            vec![egui::Event::Paste("α🙂".into())],
        );
        assert_eq!(console(&mut session).editor.as_str(), "α🙂");
        let state = egui::text_edit::TextEditState::load(&ctx, id).unwrap();
        assert!(
            !state
                .undoer()
                .has_undo(&(egui::text::CCursorRange::default(), String::new()))
        );
        drop(state);
        assert_eq!(model.output, [] as [std::string::String; 0]);
        assert!(!model.sample);
        console(&mut session).connection_ended();
        assert!(
            egui::text_edit::TextEditState::load(&ctx, id).is_none(),
            "Console left persistent toolkit text after its ownership ended"
        );
    });
}

#[test]
#[ignore = "requires SC_UI_LIVE_CHECKPOINT, SC_UI_LIVE_SC and persistent SC_UI_LIVE_WORK_ROOT"]
fn console_concrete_admission_and_last_owner_drop_match_pinned_layouts() {
    let (checkpoint, executable, _) = inputs();
    crate::with_local_shutdown(|workers| {
        let mut session = Session::open_tracked(checkpoint, Some(executable), &workers).unwrap();
        super::live_tests::await_session(&mut session, Session::ready);
        let before = session.client.as_ref().unwrap().retained_bytes();
        session.attach_console(&workers);
        let (expected, stop) = crate::console::tests::start_owner_bytes(1_048_576);
        let admitted = session.client.as_ref().unwrap().retained_bytes();
        assert_eq!(admitted - before, expected);
        let old = std::mem::replace(&mut session.console, Attachment::Unavailable);
        drop(old);
        let deadline = Instant::now() + Duration::from_secs(2);
        while !workers.console_start_ready() {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert_eq!(
            session.client.as_ref().unwrap().retained_bytes() - before,
            stop,
            "tracker still owns the actual stop allocation until retirement"
        );
        let result = workers.start_console(|| {
            Err(sc_view::error::ViewError::new(
                sc_view::error::ErrorKind::Unavailable,
                "test-only refused restart",
            ))
        });
        assert_eq!(result.err().unwrap().message, "test-only refused restart");
        assert_eq!(session.client.as_ref().unwrap().retained_bytes(), before);
        println!(
            "Console concrete startup admitted={expected}; tracker stop/control={stop}; final owner returns exact baseline={before}"
        );
    });
}

#[test]
#[ignore = "requires SC_UI_LIVE_CHECKPOINT, SC_UI_LIVE_SC and persistent SC_UI_LIVE_WORK_ROOT"]
fn console_catalog_directory_admission_releases_failed_construction() {
    let (checkpoint, executable, _) = inputs();
    crate::with_local_shutdown(|workers| {
        let mut session = Session::open_tracked(checkpoint, Some(executable), &workers).unwrap();
        wait(&mut session, &workers, available);
        let key = session.displayed_key().unwrap();
        let Attachment::Ready(console) = &mut session.console else {
            panic!("console")
        };
        crate::console::tests::verify_directory_admission(
            console,
            session.client.as_mut().unwrap(),
            key,
        );
        assert!(session.inspection_available());
        assert!(!session.disconnected);
    });
}

#[test]
#[ignore = "requires SC_UI_LIVE_CHECKPOINT, SC_UI_LIVE_SC and persistent SC_UI_LIVE_WORK_ROOT"]
fn console_selected_description_is_correlated() {
    let (checkpoint, executable, _) = inputs();
    crate::with_local_shutdown(|workers| {
        let mut session = Session::open_tracked(checkpoint, Some(executable), &workers).unwrap();
        wait(&mut session, &workers, available);
        run(&mut session, "db.stats");
        let (identity, index) = crate::console::tests::wait_selected(console(&mut session));
        session.poll();
        let (request, actual, selected) =
            crate::console::tests::correlate_description(console(&mut session));
        assert_eq!((actual, selected), (identity, index));
        console(&mut session).invalidate();
        session.poll();
        crate::console::tests::assert_late_description_dropped(
            console(&mut session),
            request,
            identity,
        );
        wait(
            &mut session,
            &workers,
            |session| matches!(&session.console,Attachment::Ready(console) if !console.occupied()),
        );
        run(&mut session, "commands db");
        wait(
            &mut session,
            &workers,
            |session| matches!(&session.console,Attachment::Ready(console) if !console.occupied()),
        );
        assert_eq!(
            console(&mut session).last_identity.unwrap().operation,
            identity.operation + 1
        );
        assert!(
            matches!(&console(&mut session).presentation,Presentation::Text(text) if text.as_str().contains("db.stats"))
        );
        assert!(!session.disconnected);
        assert!(session.inspection_available());
    });
}

#[test]
#[ignore = "requires explicit SC_UI_LIVE_CHECKPOINT, SC_UI_LIVE_SC and retained SC_UI_LIVE_WORK_ROOT"]
fn console_selected_description_identity_negatives() {
    let (checkpoint, executable, _) = inputs();
    crate::with_local_shutdown(|workers| {
        let mut session = Session::open_tracked(checkpoint, Some(executable), &workers).unwrap();
        wait(&mut session, &workers, |session| {
            available(session) && session.events.ready() && session.events.pending().is_none()
        });
        let key = session.displayed_key().unwrap();
        let Attachment::Ready(console) = &mut session.console else {
            panic!("Console")
        };
        let client = session.client.as_mut().unwrap();
        crate::console::tests::selected_description_mismatches(console, client, key);
        crate::console::tests::old_description_after_new_operation(console, client, key);
        assert!(!session.disconnected);
        assert!(session.inspection_available());
    });
}

#[test]
#[ignore = "requires SC_UI_LIVE_CHECKPOINT, SC_UI_LIVE_SC and persistent SC_UI_LIVE_WORK_ROOT"]
fn console_terminal_survives_display_change_and_worker_failure_observation() {
    let (checkpoint, executable, _) = inputs();
    crate::with_local_shutdown(|workers| {
        let mut session = Session::open_tracked(checkpoint, Some(executable), &workers).unwrap();
        wait(&mut session, &workers, available);
        let expected = session.displayed_key().unwrap();
        let scene = session.scene.clone().unwrap();
        run(&mut session, "db.stats");
        let deadline = Instant::now() + Duration::from_secs(2);
        let request = loop {
            session.poll();
            if let Some(request) = crate::console::tests::terminal_request(console(&mut session)) {
                break request;
            }
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        };
        crate::console::tests::fail_observation(console(&mut session));
        session.display.as_mut().unwrap().generation += 1;
        wait(&mut session, &workers, terminal);
        let Presentation::Terminal {
            result,
            identity,
            request: actual,
            ..
        } = &console(&mut session).presentation
        else {
            panic!("enqueued engine terminal was lost")
        };
        assert_eq!(*actual, request);
        assert_eq!(identity.expected, expected);
        assert_eq!(result.outcome, sc_view::response::CommandOutcome::Accepted);
        assert!(result.raw_report().contains("\"insts\":20"));
        assert!(
            painted_console(&mut session)
                .iter()
                .any(|label| label == "Console parser unavailable. Reopen the local session.")
        );
        assert_eq!(session.scene.as_ref().unwrap().records(), scene.records());
        assert_eq!(session.displayed_key(), Some(expected));
        assert!(!session.inspection_available());
        assert!(!session.disconnected);
    });
}

#[test]
#[ignore = "requires SC_UI_LIVE_CHECKPOINT, SC_UI_LIVE_SC and persistent SC_UI_LIVE_WORK_ROOT"]
fn console_sealed_enqueue_cost_near_negotiated_limit() {
    let (checkpoint, executable, _) = inputs();
    crate::with_local_shutdown(|workers| {
        let mut session = Session::open_tracked(checkpoint, Some(executable), &workers).unwrap();
        wait(&mut session, &workers, available);
        let key = session.displayed_key().unwrap();
        let j = session
            .client
            .as_ref()
            .unwrap()
            .negotiated_limits()
            .unwrap()
            .json_bytes;
        let files = vec!["a".repeat(4090); 254];
        let line = format!("io.read_verilog --files {}", files.join(" "));
        let request = sc_view::request::CommandRequest {
            registry_id: "io.read_verilog".into(),
            params: serde_json::json!({"files":files}),
            knob_overrides: std::collections::BTreeMap::new(),
            expected: key,
        };
        let encoded = serde_json::to_vec(&request).unwrap().len() as u64;
        assert!(encoded * 100 > j * 99);
        assert!((line.len() as u64) < j);
        assert!(encoded < j - 100);
        let mut samples = vec![];
        for _ in 0..8 {
            run(&mut session, &line);
            let deadline = Instant::now() + Duration::from_secs(5);
            while !crate::console::tests::resolving(console(&mut session)) {
                session.poll();
                assert!(Instant::now() < deadline);
                std::thread::yield_now();
            }
            while !crate::console::tests::prepared(console(&mut session)) {
                assert!(Instant::now() < deadline);
                std::thread::yield_now();
            }
            let start = Instant::now();
            session.poll();
            let elapsed = start.elapsed();
            assert!(crate::console::tests::terminal_request(console(&mut session)).is_some());
            assert!(
                elapsed < Duration::from_millis(50),
                "sealed consumer poll blocked for {elapsed:?}"
            );
            samples.push(elapsed);
            wait(&mut session, &workers, terminal);
            assert!(
                matches!(&console(&mut session).presentation,Presentation::Error(error,_) if error.kind.code()==-32006)
            );
        }
        samples.sort();
        println!(
            "Actual Console sealed enqueue: J={j}, command fields={encoded}, samples=8, median={:?}, max={:?}",
            samples[4], samples[7]
        );
    });
}

#[test]
#[ignore = "requires explicit SC_UI_LIVE_CHECKPOINT, SC_UI_LIVE_SC and retained SC_UI_LIVE_WORK_ROOT"]
#[allow(
    clippy::too_many_lines,
    reason = "one actual TextEdit timeline proves replacement atomicity, independent deletions and IME without resetting state"
)]
fn console_native_selected_oversized_paste_is_atomic() {
    use egui::text::{CCursor, CCursorRange};
    use sc_craft_adapter::docking::{Panel, PanelContent as _};
    let (checkpoint, executable, _) = inputs();
    crate::with_local_shutdown(|workers| {
        let mut session = Session::open_tracked(checkpoint, Some(executable), &workers).unwrap();
        wait(&mut session, &workers, available);
        let ctx = egui::Context::default();
        let mut model = crate::model::Model::default();
        let frame = |session: &mut Session, model: &mut crate::model::Model, events| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(900.0, 700.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    crate::panels::Panels {
                        model,
                        diagnostics: &[],
                        local: Some(session),
                    }
                    .body(ui, &Panel::Console);
                },
            );
            output.textures_delta.clear();
            output.platform_output
        };
        let original = "db.stats α🙂";
        let id = console(&mut session).editor_state_id(&ctx);
        ctx.memory_mut(|memory| memory.request_focus(id));
        let backing = crate::console::tests::editor_backing(console(&mut session));
        let j = backing.1;
        let oversized = format!("{}x", "α".repeat(j / 2));
        assert_eq!(oversized.len(), j + 1);
        for range in [0..original.chars().count(), 3..original.chars().count()] {
            console(&mut session).editor.replace_with(original);
            frame(&mut session, &mut model, vec![]);
            let mut state = egui::text_edit::TextEditState::load(&ctx, id).unwrap();
            state.cursor.set_char_range(Some(CCursorRange::two(
                CCursor::new(range.start),
                CCursor::new(range.end),
            )));
            state.store(&ctx, id);
            frame(
                &mut session,
                &mut model,
                vec![egui::Event::Paste(oversized.clone())],
            );
            assert_eq!(
                console(&mut session).editor.as_str(),
                original,
                "native selected paste changed original UTF-8 bytes"
            );
            let state = egui::text_edit::TextEditState::load(&ctx, id).unwrap();
            let cursor = state.cursor.char_range().unwrap();
            assert!(cursor.is_empty());
            assert_eq!(cursor.primary.index.0, range.end);
            assert!(console(&mut session).editor.refused);
            assert_eq!(
                crate::console::tests::editor_backing(console(&mut session)),
                backing
            );
            assert!(!console(&mut session).occupied());
            assert!(console(&mut session).last_identity.is_none());
        }
        console(&mut session).editor.replace_with(original);
        frame(&mut session, &mut model, vec![]);
        let mut state = egui::text_edit::TextEditState::load(&ctx, id).unwrap();
        state
            .cursor
            .set_char_range(Some(CCursorRange::two(CCursor::new(9), CCursor::new(11))));
        state.store(&ctx, id);
        frame(
            &mut session,
            &mut model,
            vec![egui::Event::Key {
                key: egui::Key::Backspace,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert_eq!(console(&mut session).editor.as_str(), "db.stats ");
        assert!(!console(&mut session).editor.refused);
        frame(
            &mut session,
            &mut model,
            vec![egui::Event::Paste(oversized.clone())],
        );
        assert_eq!(
            console(&mut session).editor.as_str(),
            "db.stats ",
            "refused insertion undid a separate deletion-only edit"
        );
        assert!(console(&mut session).editor.refused);
        assert!(!console(&mut session).occupied());
        // A deletion in this same frame is independent of the next empty-selection paste.
        console(&mut session).editor.replace_with(original);
        frame(&mut session, &mut model, vec![]);
        let select = |start, end| {
            let mut state = egui::text_edit::TextEditState::load(&ctx, id).unwrap();
            state.cursor.set_char_range(Some(CCursorRange::two(
                CCursor::new(start),
                CCursor::new(end),
            )));
            state.store(&ctx, id);
        };
        select(9, 11);
        frame(
            &mut session,
            &mut model,
            vec![
                egui::Event::Key {
                    key: egui::Key::Backspace,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::Paste(oversized),
            ],
        );
        assert_eq!(console(&mut session).editor.as_str(), "db.stats ");
        assert!(console(&mut session).editor.refused);
        select(0, 2);
        frame(
            &mut session,
            &mut model,
            vec![
                egui::Event::Paste("query".into()),
                egui::Event::Text("α".into()),
                egui::Event::Text("🙂".into()),
            ],
        );
        assert_eq!(console(&mut session).editor.as_str(), "queryα🙂.stats ");
        assert!(!console(&mut session).editor.refused);
        // Preserve the toolkit composition across frames, replacing only its preedit text.
        select(0, 5);
        for text in ["α", "β🙂"] {
            frame(
                &mut session,
                &mut model,
                vec![egui::Event::Ime(egui::ImeEvent::Preedit {
                    text: text.into(),
                    active_range_chars: None,
                })],
            );
            assert_eq!(
                console(&mut session).editor.as_str(),
                format!("{text}α🙂.stats ")
            );
        }
        frame(
            &mut session,
            &mut model,
            vec![egui::Event::Ime(egui::ImeEvent::Commit("好".into()))],
        );
        assert_eq!(console(&mut session).editor.as_str(), "好α🙂.stats ");
        assert_eq!(
            crate::console::tests::editor_backing(console(&mut session)),
            backing
        );
        assert!(!console(&mut session).occupied());
        assert!(console(&mut session).last_identity.is_none());
        let preedit = |text: String, active_range_chars| {
            egui::Event::Ime(egui::ImeEvent::Preedit {
                text,
                active_range_chars,
            })
        };
        let check_ime = |output: egui::PlatformOutput, committed: &str, generation: Option<u64>| {
            let ime = output.ime.expect("focused native editor IME output");
            assert_eq!(ime.owner, id);
            assert!(!ime.should_interrupt_composition);
            assert!(ime.reset_request.is_none());
            if let Some(expected) = generation {
                assert_eq!(ime.context_generation, expected);
            }
            let payload = ime.surrounding_text.available().unwrap();
            assert_eq!(payload.text, committed);
            assert_eq!(payload.cursor, committed.len());
            assert_eq!(payload.anchor, committed.len());
            ime.context_generation
        };
        // Rejected Preedit metadata is visual only. Exercise ranges inside and
        // beyond the restored extent; continuation must replace the whole preedit.
        for active in [
            None,
            Some(0..0),
            Some(0..1),
            Some(0..j / 2 + 1),
            Some(j / 2..j / 2 + 1),
        ] {
            for continue_preedit in [true, false] {
                console(&mut session).editor.replace_with("");
                select(0, 0);
                frame(&mut session, &mut model, vec![]);
                let credit = session.client.as_ref().unwrap().retained_bytes();
                let generation = check_ime(
                    frame(
                        &mut session,
                        &mut model,
                        vec![preedit("α".into(), Some(0..1))],
                    ),
                    "",
                    None,
                );
                check_ime(
                    frame(
                        &mut session,
                        &mut model,
                        vec![preedit(format!("{}x", "α".repeat(j / 2)), active.clone())],
                    ),
                    "",
                    Some(generation),
                );
                assert_eq!(console(&mut session).editor.as_str(), "α");
                assert!(console(&mut session).editor.refused);
                let state = egui::text_edit::TextEditState::load(&ctx, id).unwrap();
                let range = state.cursor.char_range().unwrap();
                assert_eq!(range.sorted_cursors().map(|cursor| cursor.index.0), [0, 1]);
                drop(state);
                if continue_preedit {
                    check_ime(
                        frame(
                            &mut session,
                            &mut model,
                            vec![preedit("β🙂".into(), Some(1..2))],
                        ),
                        "",
                        Some(generation),
                    );
                    assert_eq!(
                        console(&mut session).editor.as_str(),
                        "β🙂",
                        "continuation retained stale refused composition"
                    );
                }
                check_ime(
                    frame(
                        &mut session,
                        &mut model,
                        vec![egui::Event::Ime(egui::ImeEvent::Commit("好".into()))],
                    ),
                    "好",
                    Some(generation),
                );
                assert_eq!(console(&mut session).editor.as_str(), "好");
                frame(
                    &mut session,
                    &mut model,
                    vec![egui::Event::Text("x".into())],
                );
                assert_eq!(console(&mut session).editor.as_str(), "好x");
                assert_eq!(
                    crate::console::tests::editor_backing(console(&mut session)),
                    backing
                );
                assert_eq!(session.client.as_ref().unwrap().retained_bytes(), credit);
                assert!(!console(&mut session).occupied());
                assert!(console(&mut session).last_identity.is_none());
            }
        }
        // Commit ends composition even when refused. Restored text is retained
        // as committed text, with the cursor after it and no synthetic IME reset.
        console(&mut session).editor.replace_with("");
        select(0, 0);
        frame(&mut session, &mut model, vec![]);
        let credit = session.client.as_ref().unwrap().retained_bytes();
        let generation = check_ime(
            frame(
                &mut session,
                &mut model,
                vec![preedit("α".into(), Some(0..1))],
            ),
            "",
            None,
        );
        check_ime(
            frame(
                &mut session,
                &mut model,
                vec![egui::Event::Ime(egui::ImeEvent::Commit(format!(
                    "{}x",
                    "α".repeat(j / 2)
                )))],
            ),
            "α",
            Some(generation),
        );
        assert_eq!(console(&mut session).editor.as_str(), "α");
        assert!(console(&mut session).editor.refused);
        let state = egui::text_edit::TextEditState::load(&ctx, id).unwrap();
        let range = state.cursor.char_range().unwrap();
        assert!(range.is_empty());
        assert_eq!(range.primary.index.0, 1);
        drop(state);
        check_ime(
            frame(
                &mut session,
                &mut model,
                vec![preedit("β".into(), Some(0..1))],
            ),
            "α",
            Some(generation),
        );
        assert_eq!(console(&mut session).editor.as_str(), "αβ");
        check_ime(
            frame(
                &mut session,
                &mut model,
                vec![egui::Event::Ime(egui::ImeEvent::Commit("好".into()))],
            ),
            "α好",
            Some(generation),
        );
        frame(
            &mut session,
            &mut model,
            vec![egui::Event::Text("x".into())],
        );
        assert_eq!(console(&mut session).editor.as_str(), "α好x");
        frame(
            &mut session,
            &mut model,
            vec![egui::Event::Key {
                key: egui::Key::Backspace,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert_eq!(console(&mut session).editor.as_str(), "α好");
        assert_eq!(
            crate::console::tests::editor_backing(console(&mut session)),
            backing
        );
        assert_eq!(session.client.as_ref().unwrap().retained_bytes(), credit);
        assert!(!console(&mut session).occupied());
        assert!(console(&mut session).last_identity.is_none());
    });
}

#[test]
#[ignore = "requires explicit SC_UI_LIVE_CHECKPOINT, SC_UI_LIVE_SC and retained SC_UI_LIVE_WORK_ROOT"]
fn console_synchronous_refusal_never_allocates_another_completion() {
    let (checkpoint, executable, _) = inputs();
    crate::with_local_shutdown(|workers| {
        let mut session = Session::open_tracked(checkpoint, Some(executable), &workers).unwrap();
        wait(&mut session, &workers, available);
        let key = session.displayed_key().unwrap();
        let Attachment::Ready(console) = &mut session.console else {
            panic!("Console")
        };
        crate::console::tests::sync_no_new_completion(
            console,
            session.client.as_ref().unwrap(),
            key,
        );
    });
}

#[test]
#[ignore = "requires explicit SC_UI_LIVE_CHECKPOINT, SC_UI_LIVE_SC and retained SC_UI_LIVE_WORK_ROOT"]
fn console_production_consumer_boundaries() {
    let (checkpoint, executable, _) = inputs();
    crate::with_local_shutdown(|workers| {
        let mut session = Session::open_tracked(checkpoint, Some(executable), &workers).unwrap();
        wait(&mut session, &workers, |session| {
            available(session) && session.events.ready() && session.events.pending().is_none()
        });
        let key = session.displayed_key().unwrap();
        let Attachment::Ready(console) = &mut session.console else {
            panic!("Console")
        };
        crate::console::tests::consumer_boundaries(console, session.client.as_mut().unwrap(), key);
    });
}
#[test]
#[ignore = "requires explicit SC_UI_LIVE_CHECKPOINT, SC_UI_LIVE_SC and retained SC_UI_LIVE_WORK_ROOT"]
fn console_synchronous_consumer_failures_reuse_or_release_completion() {
    let (checkpoint, executable, _) = inputs();
    crate::with_local_shutdown(|workers| {
        let mut session = Session::open_tracked(checkpoint, Some(executable), &workers).unwrap();
        wait(&mut session, &workers, |session| {
            available(session) && session.events.ready() && session.events.pending().is_none()
        });
        let key = session.displayed_key().unwrap();
        let Attachment::Ready(console) = &mut session.console else {
            panic!("Console")
        };
        crate::console::tests::synchronous_paths(console, session.client.as_mut().unwrap(), key);
        for width in [900.0, 1440.0] {
            let labels = painted_console_width(&mut session, width);
            assert!(
                labels
                    .iter()
                    .any(|label| label == "Console local ResourceExhausted (-32004)")
            );
            assert!(
                labels.iter().any(|label| label
                    == "This submission was refused. Complete local details unavailable.")
            );
            assert!(
                labels
                    .iter()
                    .any(|label| label.contains("operation ") && label.contains("expected: "))
            );
            assert!(
                !labels
                    .iter()
                    .any(|label| label.contains("Command submitted;"))
            );
        }
    });
}
