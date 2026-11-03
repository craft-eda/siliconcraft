use super::*;
use std::time::{Duration, Instant};

#[test]
fn continuously_due_status_cannot_starve_acquisition_turn() {
    let mut start = 0;
    let mut observed = Vec::new();
    for _ in 0..12 {
        let turn = super::foreground_order(start)
            .into_iter()
            .find(|turn| *turn == 1 || *turn == 8)
            .unwrap();
        observed.push(turn);
        start = (turn + 1) % 9;
    }
    assert_eq!(observed, [1, 8, 1, 8, 1, 8, 1, 8, 1, 8, 1, 8]);
}

#[test]
fn continuously_due_foreground_classes_each_get_a_turn() {
    let mut start = 0;
    let mut observed = Vec::new();
    for _ in 0..18 {
        let turn = super::foreground_order(start)[0];
        observed.push(turn);
        start = (turn + 1) % 9;
    }
    assert_eq!(
        observed,
        [0, 1, 2, 3, 4, 5, 6, 7, 8, 0, 1, 2, 3, 4, 5, 6, 7, 8]
    );
}

#[test]
#[ignore = "requires SC_UI_LIVE_CHECKPOINT, SC_UI_LIVE_SC and persistent SC_UI_LIVE_WORK_ROOT"]
fn stable_live_cover_promotes_only_after_candidate_coverage() {
    let input = |name| {
        PathBuf::from(std::env::var_os(name).unwrap_or_else(|| panic!("explicit {name} required")))
    };
    crate::with_local_shutdown(|workers| {
        let mut session = Session::open_configured(
            LocalOpenOptions {
                checkpoint: input("SC_UI_LIVE_CHECKPOINT"),
                executable: Some(input("SC_UI_LIVE_SC")),
                mode: LocalMode::Live {
                    command_run: input("SC_UI_LIVE_WORK_ROOT")
                        .join(format!("stable-live-{}", std::process::id())),
                },
                limits: LimitConfig {
                    refresh_ms: Some(5),
                    ..LimitConfig::default()
                },
            },
            Some(&workers),
        )
        .unwrap();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 700.0));
        session.begin_stable_opening(screen).unwrap();
        let deadline = Instant::now() + Duration::from_secs(180);
        while !session.stable_coverage_ready() {
            session.poll();
            session.prepare_console();
            session.attach_console(&workers);
            assert!(!session.stable_refused, "{}", session.status);
            assert!(!session.disconnected, "{}", session.status);
            assert!(
                Instant::now() < deadline,
                "live stable opening did not complete: {}",
                session.status
            );
            std::thread::yield_now();
        }
        let stable = session.stable.as_mut().unwrap();
        let prior_incomplete = stable.incomplete;
        let prior_source_partial = stable.source_partial;
        stable.incomplete = true;
        stable.source_partial = true;
        session.requested = None;
        session.refresh_text();
        assert!(
            session.status.contains("geometry incomplete"),
            "{}",
            session.status
        );
        assert!(
            session.status.contains("some layers unavailable"),
            "{}",
            session.status
        );
        assert!(
            !session.status.contains("geometry pending"),
            "{}",
            session.status
        );
        let stable = session.stable.as_mut().unwrap();
        stable.incomplete = prior_incomplete;
        stable.source_partial = prior_source_partial;
        let old = session.displayed_key().unwrap();
        let target = session.local_target().unwrap();
        let mut peer = Client::connect_local(target, session.limits.clone()).unwrap();
        let completion = peer.take_shutdown().unwrap();
        assert!(matches!(
            peer_reply(&mut peer, RequestId(1)),
            ViewReply::Hello(_)
        ));
        let accepted = mutate(&mut peer, old);
        assert_ne!(accepted, old);
        let deadline = Instant::now() + Duration::from_secs(180);
        while session.displayed_key() != Some(accepted) {
            session.poll();
            assert!(
                session.stable_coverage_ready(),
                "incumbent cover disappeared during staging"
            );
            let displayed = session.displayed_key();
            assert!(displayed == Some(old) || displayed == Some(accepted));
            assert_eq!(
                session.stable_cover().map(sc_render::SceneCover::view_key),
                displayed,
                "cover and displayed authority must switch together"
            );
            assert!(
                Instant::now() < deadline,
                "stable candidate did not promote: {}; gate={} turn={} {}",
                session.status,
                session.client.as_ref().is_some_and(Client::foreground_busy),
                session.foreground_turn,
                session.candidate_progress()
            );
            std::thread::yield_now();
        }
        assert!(session.stable_coverage_ready());
        drop(peer);
        completion.finish().unwrap();
    });
}

#[test]
#[ignore = "requires SC_UI_LIVE_CHECKPOINT, SC_UI_LIVE_SC and persistent SC_UI_LIVE_WORK_ROOT"]
fn repeated_live_viewport_tiles_release_replaced_reply_credit() {
    let input = |name| {
        PathBuf::from(std::env::var_os(name).unwrap_or_else(|| panic!("explicit {name} required")))
    };
    crate::with_local_shutdown(|workers| {
        let options = LocalOpenOptions {
            checkpoint: input("SC_UI_LIVE_CHECKPOINT"),
            executable: Some(input("SC_UI_LIVE_SC")),
            mode: LocalMode::Live {
                command_run: input("SC_UI_LIVE_WORK_ROOT")
                    .join(format!("repeated-viewport-{}", std::process::id())),
            },
            limits: LimitConfig::default(),
        };
        let mut session = Session::open_configured(options, Some(&workers)).unwrap();
        await_session(&mut session, Session::ready);
        let key = session.displayed_key().unwrap();
        let die = session.die.expect("source must have physical die bounds");
        let initial_bytes = session.client.as_ref().unwrap().retained_bytes();
        for round in 1..=16 {
            let mut bounds = die;
            bounds.width += f64::from(round);
            let previous = session.proof.as_ref().unwrap().0;
            session.request_view(bounds);
            await_session(&mut session, |s| {
                s.proof.as_ref().is_some_and(|(id, _)| *id != previous)
                    && s.tile_request.0.is_none()
                    && s.wanted == s.requested
            });
            assert_eq!(session.displayed_key(), Some(key));
            assert!(session.inspection_available());
            assert_eq!(
                session.scene.as_ref().unwrap().records().len() as u64,
                session.limits.tile_records,
                "regression requires a source large enough to fill the tile cap"
            );
            eprintln!(
                "live viewport round={round} retained_bytes={} records={}",
                session.client.as_ref().unwrap().retained_bytes(),
                session.scene.as_ref().unwrap().records().len()
            );
        }
        let (id, proof) = session.proof.as_ref().unwrap();
        let client = session.client.as_ref().unwrap();
        assert!(
            client.cached(*id).is_none(),
            "displayed tile retained a second cache owner"
        );
        assert!(client.accept(session.display.as_ref().unwrap(), *id, proof));
        assert!(
            client.retained_bytes() <= initial_bytes + 1_048_576,
            "replaced viewport replies retained credit: initial={initial_bytes}, final={}",
            client.retained_bytes()
        );
        // A decoded viewport can become stale between Client::poll and application.
        let incumbent = *id;
        let mut bounds = die;
        bounds.width += 17.0;
        session.request_view(bounds);
        session.drive();
        let stale = session.tile_request.0.expect("next viewport submitted");
        let deadline = Instant::now() + Duration::from_secs(20);
        let reply = loop {
            let events = session.client.as_mut().unwrap().poll();
            let mut completed = None;
            for event in events {
                let ClientEvent::Response { request, reply } = event else {
                    panic!("unexpected transport disconnect");
                };
                if request == stale {
                    completed = Some(reply.unwrap());
                } else if !session.route_consumers(request, reply.clone()) {
                    session.apply(request, reply.unwrap());
                }
            }
            if let Some(reply) = completed {
                break reply;
            }
            assert!(Instant::now() < deadline, "missing completed viewport");
            std::thread::sleep(Duration::from_millis(1));
        };
        assert!(session.client.as_ref().unwrap().cached(stale).is_some());
        session.tile_request = LatestRequest::default();
        session.apply(stale, reply.clone());
        let client = session.client.as_ref().unwrap();
        assert!(
            client.cached(stale).is_none(),
            "stale tile retained cache ownership"
        );
        assert_eq!(session.proof.as_ref().unwrap().0, incumbent);
        assert!(client.accept(session.display.as_ref().unwrap(), stale, &reply));
    });
}

#[test]
fn configured_live_policy_preserves_explicit_limits_and_literal_argv() {
    let mut options = LocalOpenOptions {
        checkpoint: "--source a';$().sckpt".into(),
        executable: Some("/a b/sc".into()),
        mode: LocalMode::Live {
            command_run: "--work a';$()".into(),
        },
        limits: LimitConfig::default(),
    };
    assert_eq!(options.resolve().unwrap().limits.lease_per_client, 2);
    options.limits.lease_per_client = Some(1);
    assert_eq!(options.resolve().unwrap().limits.lease_per_client, 1);
    options.limits.lease_per_client = Some(3);
    options.limits.lease_global = Some(2);
    assert!(
        options
            .resolve()
            .unwrap_err()
            .contains("lease_per_client exceeds")
    );
    let command = configured_serve_command(
        Path::new("/a b/sc"),
        &options,
        Path::new("/tmp/discovery a"),
        Some(Path::new("/tmp/limits a")),
    );
    assert_eq!(
        command.get_args().collect::<Vec<_>>(),
        [
            "serve",
            "--run",
            "/tmp/discovery a",
            "--limits",
            "/tmp/limits a",
            "--live",
            "--command-run",
            "--work a';$()",
            "--",
            "--source a';$().sckpt"
        ]
    );
    assert!(command.get_current_dir().is_none());
}

#[test]
fn refresh_deadline_pause_and_key_coalescing_are_explicit() {
    let now = Instant::now();
    let mut refresh = live::Refresh::new(now);
    let a = test_support::key();
    let b = sc_view::ViewKey { epoch: 9, ..a };
    let c = sc_view::ViewKey {
        design: 2,
        epoch: 0,
        ..a
    };
    refresh.observed = Some(sc_view::response::SessionStatus::query_only(
        a.session,
        Some(b),
    ));
    assert_eq!(refresh.acquisition_due(now, Some(a)), Some(b));
    refresh.next_acquire = now + Duration::from_millis(200);
    refresh.observed.as_mut().unwrap().key = Some(c);
    assert_eq!(
        refresh.acquisition_due(now + Duration::from_millis(199), Some(a)),
        None
    );
    assert_eq!(
        refresh.acquisition_due(now + Duration::from_millis(200), Some(a)),
        Some(c)
    );
    refresh.continuous = false;
    assert_eq!(
        refresh.acquisition_due(now + Duration::from_secs(1), Some(a)),
        None
    );
    refresh.continuous = true;
    refresh.expired = true;
    assert_eq!(
        refresh.acquisition_due(now + Duration::from_secs(1), Some(a)),
        None
    );
    refresh.expired = false;
    assert_eq!(
        refresh.acquisition_due(now + Duration::from_secs(1), Some(c)),
        None
    );
    refresh.observed.as_mut().unwrap().key = None;
    assert_eq!(
        refresh.acquisition_due(now + Duration::from_secs(1), Some(a)),
        None
    );
}

#[test]
fn normal_resume_keeps_retry_deadline_and_coalesces_latest_intent() {
    let mut session = test_support::connected_session();
    session.mode = LocalMode::Live {
        command_run: "work".into(),
    };
    let old = session.displayed_key();
    let a = test_support::key();
    let b = sc_view::ViewKey { epoch: 9, ..a };
    let c = sc_view::ViewKey {
        design: 2,
        epoch: 0,
        ..a
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    session.live.next_acquire = deadline;
    session.live.observed = Some(sc_view::response::SessionStatus::query_only(
        a.session,
        Some(b),
    ));
    session.set_continuous_update(false);
    session.live.observed.as_mut().unwrap().key = Some(c);
    session.set_continuous_update(true);
    assert_eq!(
        session.live.next_acquire, deadline,
        "normal resume erased a retained retry deadline"
    );
    assert_eq!(
        session
            .live
            .acquisition_due(deadline.checked_sub(Duration::from_millis(1)).unwrap(), old),
        None
    );
    assert_eq!(session.live.acquisition_due(deadline, old), Some(c));
    session.drive_refresh(deadline);
    assert_eq!(
        session.live.acquisition_due(deadline, old),
        None,
        "one allowed tick produced another acquisition intent"
    );
    assert_eq!(session.displayed_key(), old);
}

#[test]
fn failed_acquisition_waits_for_another_tick_and_keeps_display() {
    let mut session = test_support::connected_session();
    let old = session.displayed_key();
    let latest = sc_view::ViewKey {
        design: 2,
        ..test_support::key()
    };
    session.mode = LocalMode::Live {
        command_run: "work".into(),
    };
    session.live.observed = Some(sc_view::response::SessionStatus::query_only(
        latest.session,
        Some(latest),
    ));
    session.live.next_acquire = Instant::now().checked_sub(Duration::from_secs(1)).unwrap();
    session.acquiring = Some(RequestId(7));
    let now = Instant::now();
    assert!(session.handle_refresh_error(
        RequestId(7),
        &sc_view::error::ViewError::new(
            sc_view::error::ErrorKind::Unavailable,
            "publication not ready"
        )
    ));
    assert_eq!(
        session.live.acquisition_due(now, old),
        None,
        "failed acquisition retried within the same tick"
    );
    assert_eq!(
        session
            .live
            .acquisition_due(Instant::now() + Duration::from_millis(200), old),
        Some(latest)
    );
    assert_eq!(session.displayed_key(), old);
    assert_eq!(
        session.scene.as_ref().unwrap().records()[0].coordinates,
        [10, 10, 20, 20]
    );
}

pub(super) fn await_session(session: &mut Session, mut ready: impl FnMut(&Session) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !ready(session) {
        session.poll();
        assert!(!session.disconnected, "{}", session.status);
        assert!(Instant::now() < deadline, "timed out: {}", session.status);
        std::thread::sleep(Duration::from_millis(1));
    }
}
fn peer_reply(peer: &mut Client, id: RequestId) -> ViewReply {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        for event in peer.poll() {
            match event {
                ClientEvent::Response { request, reply } if request == id => return reply.unwrap(),
                ClientEvent::Disconnected(error) => panic!("{error}"),
                ClientEvent::Response { .. } => {}
            }
        }
        assert!(Instant::now() < deadline, "missing peer response {id:?}");
        std::thread::sleep(Duration::from_millis(1));
    }
}
fn mutate(peer: &mut Client, key: sc_view::ViewKey) -> sc_view::ViewKey {
    let id = peer
        .submit(&Request::CommandRequest(sc_view::request::CommandRequest {
            expected: key,
            registry_id: "place.global".into(),
            params: serde_json::json!({"init":"center"}),
            knob_overrides: std::collections::BTreeMap::new(),
        }))
        .unwrap();
    let ViewReply::Command(result) = peer_reply(peer, id) else {
        panic!("missing command report")
    };
    let report = result.decode_report().unwrap();
    assert_eq!(
        result.outcome,
        sc_view::response::CommandOutcome::Accepted,
        "{report:?}"
    );
    result.key.unwrap()
}
#[test]
#[ignore = "requires SC_UI_LIVE_CHECKPOINT, SC_UI_LIVE_SC and persistent SC_UI_LIVE_WORK_ROOT"]
#[allow(
    clippy::too_many_lines,
    reason = "one real managed session checks source, pause, credit refusal, promotion and cleanup"
)]
fn real_live_managed_policy_pause_refusal_promotion_and_retained_work() {
    let checkpoint =
        PathBuf::from(std::env::var_os("SC_UI_LIVE_CHECKPOINT").expect("explicit source"));
    let executable = PathBuf::from(std::env::var_os("SC_UI_LIVE_SC").expect("explicit companion"));
    let root =
        PathBuf::from(std::env::var_os("SC_UI_LIVE_WORK_ROOT").expect("persistent test work root"));
    let before = std::fs::read(&checkpoint).unwrap();
    for (number, policy, global) in [(0, 2, 8), (1, 1, 8), (2, 2, 2)] {
        let work = root.join(format!("unit-{number}-{} work a';$()", std::process::id()));
        let mut discovery = None;
        let mut exit_observer = None;
        crate::with_local_shutdown(|workers| {
            let options = LocalOpenOptions {
                checkpoint: checkpoint.clone(),
                executable: Some(executable.clone()),
                mode: LocalMode::Live {
                    command_run: work.clone(),
                },
                limits: LimitConfig {
                    lease_per_client: Some(policy),
                    lease_global: Some(global),
                    ..LimitConfig::default()
                },
            };
            let mut session = Session::open_configured(options, Some(&workers)).unwrap();
            await_session(&mut session, Session::ready);
            exit_observer = Some(session.local_exit_observer());
            assert_eq!(session.local_limits().lease_per_client, policy);
            assert_eq!(
                session.observed_status().unwrap().mode,
                sc_view::response::SessionMode::Live
            );
            let target = session.local_target().unwrap();
            discovery = Some(target.run.clone());
            let mut peer = Client::connect_local(target, session.limits.clone()).unwrap();
            let completion = peer.take_shutdown().unwrap();
            let ViewReply::Hello(hello) = peer_reply(&mut peer, RequestId(1)) else {
                panic!("hello missing")
            };
            assert_eq!(hello.limits.lease_per_client, policy);
            let old = session.displayed_key().unwrap();
            let old_scene = session.scene.clone().unwrap();
            let object = old_scene
                .records()
                .iter()
                .find(|record| record.layer == LayerKind::Instances)
                .unwrap()
                .object
                .unwrap();
            session.select(vec![ObjectRef { key: old, object }]);
            await_session(&mut session, |s| s.inspection.properties.is_some());
            let old_properties = session.inspection.properties.clone().unwrap();
            session.set_continuous_update(false);
            let count = session.refresh_counts().0;
            let blocker = if global == 2 {
                let id = peer
                    .submit(&Request::AcquireLatest(AcquireLatest {}))
                    .unwrap();
                let ViewReply::Lease(lease) = peer_reply(&mut peer, id) else {
                    panic!("blocker lease missing")
                };
                Some((*lease).clone())
            } else {
                None
            };
            let accepted = mutate(&mut peer, old);
            assert_ne!(accepted, old);
            await_session(&mut session, |s| {
                s.observed_status().and_then(|status| status.key) == Some(accepted)
            });
            assert_eq!(session.displayed_key(), Some(old));
            assert_eq!(
                session.scene.as_ref().unwrap().records(),
                old_scene.records()
            );
            assert_eq!(
                session.inspection.properties.as_deref(),
                Some(&*old_properties)
            );
            assert_eq!(session.refresh_counts().0, count);
            session.set_continuous_update(true);
            if policy == 1 || global == 2 {
                await_session(&mut session, |s| s.status.contains("Update unavailable"));
                assert_eq!(session.displayed_key(), Some(old));
                assert!(session.inspection_available());
                assert_eq!(
                    session.inspection.selected,
                    [ObjectRef { key: old, object }]
                );
            }
            if let Some(lease) = blocker {
                let id = peer
                    .submit(&Request::ReleaseLease(sc_view::request::ReleaseLease {
                        lease: lease.lease,
                        key: lease.key,
                    }))
                    .unwrap();
                peer_reply(&mut peer, id);
            }
            if policy == 2 {
                await_session(&mut session, |s| s.displayed_key() == Some(accepted));
                assert_eq!(session.inspection.selected, [] as [sc_view::ObjectRef; 0]);
                assert!(session.inspection.properties.is_none());
                assert!(session.inspection.net.is_none());
                assert!(
                    old_scene
                        .records()
                        .iter()
                        .filter(|r| r.layer == LayerKind::Instances)
                        .any(
                            |old_record| session.scene.as_ref().unwrap().records().iter().any(
                                |r| r.object == old_record.object
                                    && r.layer == LayerKind::Instances
                                    && r.coordinates != old_record.coordinates
                            )
                        ),
                    "accepted placement changed no real geometry"
                );
                session.select(vec![ObjectRef { key: old, object }]);
                assert_eq!(session.inspection.selected, [] as [sc_view::ObjectRef; 0]);
                session.select(vec![ObjectRef {
                    key: accepted,
                    object,
                }]);
                await_session(&mut session, |s| s.inspection.properties.is_some());
                assert_eq!(
                    session.inspection.properties.as_ref().unwrap().key,
                    accepted
                );
                session.display.as_mut().unwrap().generation += 1;
                session.poll();
                assert!(!session.disconnected);
                assert!(!session.inspection_available());
                assert!(!session.ready());
                assert_eq!(session.inspection.selected, [] as [sc_view::ObjectRef; 0]);
                assert!(session.client.is_some());
                assert_eq!(session.displayed_key(), Some(accepted));
                session.set_continuous_update(true);
                await_session(&mut session, Session::ready);
                assert_eq!(session.displayed_key(), Some(accepted));
            }
            drop(peer);
            completion.finish().unwrap();
        });
        assert!(
            work.join("checkpoints").is_dir(),
            "normal close deleted accepted persistent work"
        );
        assert!(
            !discovery.unwrap().exists(),
            "owned discovery survived completion"
        );
        let exit = exit_observer
            .unwrap()
            .lock()
            .unwrap()
            .expect("owner omitted reaped completion facts");
        assert_eq!(exit.code, Some(143));
        assert!(exit.graceful_requested);
        assert!(!exit.success);
        assert_eq!(
            std::fs::read(&checkpoint).unwrap(),
            before,
            "live open changed source bytes"
        );
    }
}

#[test]
#[ignore = "requires SC_UI_LIVE_CHECKPOINT, SC_UI_LIVE_SC and persistent SC_UI_LIVE_WORK_ROOT"]
#[allow(
    clippy::too_many_lines,
    reason = "one real active-close witness checks admitted work, prompt UI stop, reaping and exact accepted checkpoint reopen"
)]
fn real_live_close_after_accepted_command_reopens_exact_checkpoint() {
    let checkpoint =
        PathBuf::from(std::env::var_os("SC_UI_LIVE_CHECKPOINT").expect("explicit source"));
    let executable = PathBuf::from(std::env::var_os("SC_UI_LIVE_SC").expect("explicit companion"));
    let root =
        PathBuf::from(std::env::var_os("SC_UI_LIVE_WORK_ROOT").expect("persistent test work root"));
    let work = root.join(format!("close-accepted-{}", std::process::id()));
    let (peer, completion, discovery, before_geometry) = crate::with_local_shutdown(|workers| {
        let options = LocalOpenOptions {
            checkpoint: checkpoint.clone(),
            executable: Some(executable.clone()),
            mode: LocalMode::Live {
                command_run: work.clone(),
            },
            limits: LimitConfig::default(),
        };
        let mut session = Session::open_configured(options, Some(&workers)).unwrap();
        await_session(&mut session, Session::ready);
        let target = session.local_target().unwrap();
        let discovery = target.run.clone();
        let mut peer = Client::connect_local(target, session.limits.clone()).unwrap();
        let completion = peer.take_shutdown().unwrap();
        peer_reply(&mut peer, RequestId(1));
        let key = session.displayed_key().unwrap();
        let before_geometry = session
            .scene
            .as_ref()
            .unwrap()
            .records()
            .iter()
            .filter(|record| record.layer == LayerKind::Instances)
            .map(|record| (record.object.unwrap(), record.coordinates))
            .collect::<std::collections::BTreeMap<_, _>>();
        let command = peer
            .submit(&Request::CommandRequest(sc_view::request::CommandRequest {
                expected: key,
                registry_id: "place.global".into(),
                params: serde_json::json!({"init":"center"}),
                knob_overrides: std::collections::BTreeMap::new(),
            }))
            .unwrap();
        let ViewReply::Command(terminal) = peer_reply(&mut peer, command) else {
            panic!("missing actual command terminal")
        };
        assert_eq!(
            terminal.outcome,
            sc_view::response::CommandOutcome::Accepted
        );
        assert!(terminal.key.is_some_and(|accepted| accepted != key));
        assert!(
            work.join("checkpoints/session_command.c1.sckpt").is_file(),
            "accepted terminal preceded its committed checkpoint"
        );
        let start = Instant::now();
        drop(session);
        assert!(
            start.elapsed() < Duration::from_millis(100),
            "UI drop waited for active writer"
        );
        (peer, completion, discovery, before_geometry)
    });
    drop(peer);
    completion.finish().unwrap();
    let accepted = work.join("checkpoints/session_command.c1.sckpt");
    assert!(
        accepted.is_file(),
        "close did not retain the exact accepted command checkpoint"
    );
    assert!(!discovery.exists());
    let after_geometry = crate::with_local_shutdown(|workers| {
        let mut reopened =
            Session::open_tracked(accepted.clone(), Some(executable), &workers).unwrap();
        await_session(&mut reopened, Session::ready);
        reopened
            .scene
            .as_ref()
            .unwrap()
            .records()
            .iter()
            .filter(|record| record.layer == LayerKind::Instances)
            .map(|record| (record.object.unwrap(), record.coordinates))
            .collect::<std::collections::BTreeMap<_, _>>()
    });
    assert_eq!(after_geometry.len(), 20);
    assert!(
        after_geometry
            .iter()
            .any(|(object, bounds)| before_geometry.get(object) != Some(bounds)),
        "accepted checkpoint did not retain actual placement work"
    );
    std::fs::write(work.join("review-close.json"),serde_json::to_vec_pretty(&serde_json::json!({"accepted_terminal_observed":true,"terminal_before_close":true,"accepted_checkpoint":accepted,"discovery_removed":true,"before":before_geometry.iter().map(|(object,bounds)|serde_json::json!({"object":object,"bounds":bounds})).collect::<Vec<_>>(),"after":after_geometry.iter().map(|(object,bounds)|serde_json::json!({"object":object,"bounds":bounds})).collect::<Vec<_>>()})).unwrap()).unwrap();
}
