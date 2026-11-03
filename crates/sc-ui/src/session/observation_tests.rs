use super::*;

#[test]
#[ignore = "requires explicit SC_UI_LIVE_CHECKPOINT and matching SC_UI_LIVE_SC"]
#[expect(
    clippy::too_many_lines,
    reason = "one witness checks notification-driven opening and replacement"
)]
fn notification_driven_opening_progresses_without_periodic_polling() {
    crate::with_local_shutdown(|workers| {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let wake: sc_view::client::WakeNotifier = std::sync::Arc::new(move || {
            let _ = tx.try_send(());
        });
        let mut session = Session::open_configured_with_wake(
            LocalOpenOptions::checkpoint(
                input("SC_UI_LIVE_CHECKPOINT"),
                Some(input("SC_UI_LIVE_SC")),
            ),
            Some(&workers),
            Some(wake.clone()),
        )
        .unwrap();
        session
            .begin_stable_opening(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 700.0),
            ))
            .unwrap();
        let end = Instant::now() + Duration::from_secs(120);
        loop {
            session.poll();
            session.prepare_console();
            session.attach_console(&workers);
            assert!(
                !session.disconnected && !session.stable_refused,
                "{}",
                session.status
            );
            if session.stable_coverage_ready() {
                break;
            }
            let now = Instant::now();
            assert!(
                now < end,
                "notification-driven opening stalled: {}",
                session.status
            );
            let deadline = session
                .next_repaint_deadline(now)
                .map_or(end, |at| at.min(end));
            match rx.recv_timeout(deadline.saturating_duration_since(now)) {
                Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    panic!("repaint notifier disconnected")
                }
            }
        }
        let mut replacement = Session::open_configured_with_wake(
            LocalOpenOptions::checkpoint(
                input("SC_UI_LIVE_CHECKPOINT"),
                Some(input("SC_UI_LIVE_SC")),
            ),
            Some(&workers),
            Some(wake),
        )
        .unwrap();
        replacement
            .begin_stable_opening(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 700.0),
            ))
            .unwrap();
        let end = Instant::now() + Duration::from_secs(120);
        loop {
            session.poll();
            replacement.poll();
            replacement.prepare_console();
            replacement.attach_console(&workers);
            assert!(
                session.stable_coverage_ready(),
                "incumbent cover lost during replacement"
            );
            assert!(
                !replacement.disconnected && !replacement.stable_refused,
                "{}",
                replacement.status
            );
            if replacement.stable_coverage_ready() {
                break;
            }
            let now = Instant::now();
            assert!(
                now < end,
                "notification-driven replacement stalled: {}",
                replacement.status
            );
            let deadline = [
                session.next_repaint_deadline(now),
                replacement.next_repaint_deadline(now),
            ]
            .into_iter()
            .flatten()
            .min()
            .unwrap_or(end)
            .min(end);
            match rx.recv_timeout(deadline.saturating_duration_since(now)) {
                Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    panic!("repaint notifier disconnected")
                }
            }
        }
        drop(session);
        let end = Instant::now() + Duration::from_secs(20);
        while !matches!(replacement.console, crate::console::Attachment::Ready(_)) {
            replacement.poll();
            replacement.attach_console(&workers);
            if matches!(replacement.console, crate::console::Attachment::Ready(_)) {
                break;
            }
            let now = Instant::now();
            assert!(now < end, "parser retirement did not finish");
            let deadline = replacement
                .next_repaint_deadline(now)
                .unwrap_or(end)
                .min(end);
            match rx.recv_timeout(deadline.saturating_duration_since(now)) {
                Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    panic!("repaint notifier disconnected")
                }
            }
        }
    });
}

#[test]
#[ignore = "requires explicit SC_UI_LIVE_CHECKPOINT and matching SC_UI_LIVE_SC"]
fn console_worker_publishes_wakes_with_a_negotiated_client() {
    crate::with_local_shutdown(|workers| {
        let mut session = Session::open_tracked(
            input("SC_UI_LIVE_CHECKPOINT"),
            Some(input("SC_UI_LIVE_SC")),
            &workers,
        )
        .unwrap();
        live_tests::await_session(&mut session, Session::ready);
        let key = session.displayed_key().unwrap();
        crate::console::worker::verify_wake_publication(session.client.as_ref().unwrap(), key);
    });
}

#[test]
#[ignore = "requires explicit SC_UI_LIVE_CHECKPOINT and matching SC_UI_LIVE_SC"]
#[expect(
    clippy::too_many_lines,
    reason = "one witness checks opening, reuse and stale authority"
)]
fn stable_fresh_and_replacement_openings_publish_coherent_cover() {
    crate::with_local_shutdown(|workers| {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 700.0));
        let open = || {
            Session::open_tracked(
                input("SC_UI_LIVE_CHECKPOINT"),
                Some(input("SC_UI_LIVE_SC")),
                &workers,
            )
            .unwrap()
        };
        let wake_count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let wake_counter = wake_count.clone();
        let wake: sc_view::client::WakeNotifier = std::sync::Arc::new(move || {
            wake_counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        });
        let mut first = Session::open_configured_with_wake(
            LocalOpenOptions::checkpoint(
                input("SC_UI_LIVE_CHECKPOINT"),
                Some(input("SC_UI_LIVE_SC")),
            ),
            Some(&workers),
            Some(wake),
        )
        .unwrap();
        first.begin_stable_opening(screen).unwrap();
        let deadline = Instant::now() + Duration::from_secs(60);
        while !first.stable_coverage_ready() {
            first.poll();
            first.prepare_console();
            first.attach_console(&workers);
            assert!(!first.stable_refused, "{}", first.status);
            assert!(!first.disconnected, "{}", first.status);
            assert!(
                Instant::now() < deadline,
                "fresh stable cover did not become ready: {}",
                first.status
            );
            std::thread::yield_now();
        }
        assert!(first.die.is_some(), "fit must retain the exact die bounds");
        assert!(
            wake_count.load(std::sync::atomic::Ordering::SeqCst) > 1,
            "opening and response delivery must request repaint"
        );
        let mut second = open();
        second.begin_stable_opening(screen).unwrap();
        let deadline = Instant::now() + Duration::from_secs(60);
        while !second.stable_coverage_ready() {
            first.poll();
            second.poll();
            second.prepare_console();
            second.attach_console(&workers);
            assert!(!second.stable_refused, "{}", second.status);
            assert!(!second.disconnected, "{}", second.status);
            assert!(
                first.stable_coverage_ready(),
                "opening replacement lost the current cover"
            );
            assert!(
                Instant::now() < deadline,
                "replacement stable cover did not become ready: {}",
                second.status
            );
            std::thread::yield_now();
        }
        assert!(second.die.is_some());
        first
            .viewport
            .zoom_at(1.0 / first.viewport.scale(), screen.center());
        let a = Rect {
            x: -1_000_000_000.0,
            y: -1_000_000_000.0,
            width: 100.0,
            height: 100.0,
        };
        let b = Rect {
            x: a.x + 4096.0,
            ..a
        };
        for bounds in [a, b] {
            first.request_view(bounds);
            let deadline = Instant::now() + Duration::from_secs(60);
            while !first
                .stable
                .as_ref()
                .is_some_and(tiles::StableTiles::settled)
            {
                first.poll();
                assert!(!first.disconnected, "{}", first.status);
                assert!(
                    Instant::now() < deadline,
                    "stable revisit setup did not settle: {}",
                    first.status
                );
                std::thread::yield_now();
            }
        }
        let requests = first.stable.as_ref().unwrap().request_count();
        #[cfg(feature = "review-metrics")]
        let before = first.review_counters().unwrap();
        first.request_view(a);
        assert!(
            first.stable.as_ref().unwrap().settled(),
            "cached cover A must recompose immediately"
        );
        first.poll();
        assert_eq!(
            first.stable.as_ref().unwrap().request_count(),
            requests,
            "A→B→A must reuse admitted tiles without another query"
        );
        #[cfg(feature = "review-metrics")]
        {
            let after = first.review_counters().unwrap();
            assert!(before.tile_requests > 0 && before.decoded_tiles > 0);
            assert!(before.tile_decode_ns > 0);
            assert_eq!(after.connection, before.connection);
            assert_eq!(after.tile_requests, before.tile_requests);
            assert_eq!(after.decoded_tiles, before.decoded_tiles);
            assert!(after.cache_hits > before.cache_hits);
            assert!(after.stream_read_bytes > 0 && after.stream_written_bytes > 0);
            assert!(after.cover_prepare_ns > before.cover_prepare_ns);
        }
        for (session, expired) in [(&mut first, false), (&mut second, true)] {
            let original_cover = session.cover.as_ref().unwrap().regions().len();
            let generation = session.stable.as_ref().unwrap().interest_generation();
            if expired {
                session.live.expired = true;
            } else {
                session.disconnected = true;
            }
            session.status = "Stale authority".into();
            session.visibility.set(LayerKind::Pins, false);
            session.refresh_visible_layers();
            session.request_view(b);
            assert_eq!(session.status, "Stale authority");
            assert_eq!(
                session.cover.as_ref().unwrap().regions().len(),
                original_cover
            );
            assert_eq!(
                session.stable.as_ref().unwrap().interest_generation(),
                generation
            );
        }
    });
}

#[test]
#[ignore = "requires explicit SC_UI_LIVE_CHECKPOINT and matching SC_UI_LIVE_SC"]
#[expect(
    clippy::too_many_lines,
    reason = "one witness retains pinned coverage through real resident pressure"
)]
fn stable_resident_pressure_evicts_unpinned_real_tiles() {
    crate::with_local_shutdown(|workers| {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(300.0, 200.0));
        let mut first = Session::open_tracked(
            input("SC_UI_LIVE_CHECKPOINT"),
            Some(input("SC_UI_LIVE_SC")),
            &workers,
        )
        .unwrap();
        for layer in LAYERS {
            first.visibility.set(layer, layer == LayerKind::Instances);
        }
        first.begin_stable_opening(screen).unwrap();
        let deadline = Instant::now() + Duration::from_secs(60);
        while !first.stable_coverage_ready() {
            first.poll();
            first.prepare_console();
            first.attach_console(&workers);
            assert!(!first.stable_refused, "{}", first.status);
            assert!(!first.disconnected, "{}", first.status);
            assert!(
                Instant::now() < deadline,
                "pressure setup did not open: {}",
                first.status
            );
            std::thread::yield_now();
        }
        first
            .viewport
            .zoom_at(1.0 / first.viewport.scale(), screen.center());
        let a = Rect {
            x: -1_000_000_000.0,
            y: -1_000_000_000.0,
            width: 100.0,
            height: 100.0,
        };
        let b = Rect {
            x: a.x + 4096.0,
            ..a
        };
        for bounds in [a, b, a] {
            first.request_view(bounds);
            let deadline = Instant::now() + Duration::from_secs(60);
            while !first
                .stable
                .as_ref()
                .is_some_and(tiles::StableTiles::settled)
            {
                first.poll();
                assert!(!first.disconnected, "{}", first.status);
                assert!(
                    Instant::now() < deadline,
                    "pressure setup did not settle: {}",
                    first.status
                );
                std::thread::yield_now();
            }
        }
        let deadline = Instant::now() + Duration::from_secs(20);
        while first.client.as_ref().unwrap().foreground_busy() {
            for event in first.client.as_mut().unwrap().poll() {
                match event {
                    sc_view::client::ClientEvent::Response { request, reply } => {
                        if !first.route_consumers(request, reply.clone()) {
                            match reply {
                                Ok(reply) => first.apply(request, reply),
                                Err(error) => panic!("{error}"),
                            }
                        }
                    }
                    sc_view::client::ClientEvent::Disconnected(error) => panic!("{error}"),
                }
            }
            let _ = first.client.as_mut().unwrap().retry_foreground_settlement();
            assert!(
                Instant::now() < deadline,
                "foreground gate did not settle before pressure test"
            );
        }
        let remaining = first
            .client
            .as_ref()
            .unwrap()
            .foreground_resident_remaining()
            .unwrap();
        assert!(
            remaining > 1,
            "pressure witness requires spare resident credit"
        );
        assert!(
            first.stable.as_ref().unwrap().request_count() < 1000,
            "pressure setup must remain far below the derived default cache slot bound"
        );
        let (count, capacity) = first.stable.as_ref().unwrap().cache_slots();
        assert!(
            count < capacity,
            "pressure must occur below the entry-count limit"
        );
        let blocker = first
            .client
            .as_ref()
            .unwrap()
            .reserve_foreground_resident_bytes(remaining - 1)
            .unwrap();
        let pinned = first.cover.as_ref().unwrap().regions()[0].scene.clone();
        let previous_regions = first.cover.as_ref().unwrap().regions().len();
        let c = Rect { width: 1124.0, ..a };
        let evictions = first.stable.as_ref().unwrap().eviction_count();
        first.request_view(c);
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            first.poll();
            let stable = first.stable.as_ref().unwrap();
            if stable.eviction_count() > evictions {
                break;
            }
            assert!(
                !stable.incomplete,
                "replacement refused despite reclaimable cached tiles"
            );
            assert!(
                Instant::now() < deadline,
                "resident pressure did not trigger LRU eviction"
            );
            std::thread::yield_now();
        }
        assert!(
            !first.stable.as_ref().unwrap().incomplete,
            "the replacement must settle after eviction"
        );
        assert!(
            first.cover.as_ref().unwrap().regions().len() > previous_regions,
            "the newly settled region must be published before the full cover arrives"
        );
        assert!(
            first
                .cover
                .as_ref()
                .unwrap()
                .regions()
                .iter()
                .any(|region| std::ptr::eq(region.scene.metadata(), pinned.metadata())),
            "the pinned incumbent region must remain visible during eviction"
        );
        drop(blocker);
    });
}

fn drain_foreground(session: &mut Session) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while session.client.as_ref().unwrap().foreground_busy() {
        for event in session.client.as_mut().unwrap().poll() {
            match event {
                sc_view::client::ClientEvent::Response { request, reply } => {
                    if !session.route_consumers(request, reply.clone()) {
                        match reply {
                            Ok(reply) => session.apply(request, reply),
                            Err(error) => panic!("{error}"),
                        }
                    }
                }
                sc_view::client::ClientEvent::Disconnected(error) => panic!("{error}"),
            }
        }
        let _ = session
            .client
            .as_mut()
            .unwrap()
            .retry_foreground_settlement();
        assert!(
            Instant::now() < deadline,
            "foreground request did not retire"
        );
        std::thread::yield_now();
    }
}

#[test]
#[ignore = "requires explicit SC_UI_LIVE_CHECKPOINT and matching SC_UI_LIVE_SC"]
#[expect(
    clippy::too_many_lines,
    reason = "one witness compares internal and externally pinned replacement"
)]
fn stable_atomic_replacement_preserves_external_scene_and_metadata_pins() {
    crate::with_local_shutdown(|workers| {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(300.0, 200.0));
        let mut session = Session::open_tracked(
            input("SC_UI_LIVE_CHECKPOINT"),
            Some(input("SC_UI_LIVE_SC")),
            &workers,
        )
        .unwrap();
        for layer in LAYERS {
            session.visibility.set(layer, layer == LayerKind::Instances);
        }
        session.begin_stable_opening(screen).unwrap();
        let deadline = Instant::now() + Duration::from_secs(60);
        while !session.stable_coverage_ready() {
            session.poll();
            session.prepare_console();
            session.attach_console(&workers);
            assert!(!session.stable_refused, "{}", session.status);
            assert!(
                Instant::now() < deadline,
                "atomic replacement setup did not open: {}",
                session.status
            );
            std::thread::yield_now();
        }
        session
            .viewport
            .zoom_at(1.0 / session.viewport.scale(), screen.center());
        for mode in 0..3 {
            let bounds = Rect {
                x: -1_000_000_000.0 + f64::from(mode) * 8192.0,
                y: -1_000_000_000.0,
                width: 100.0,
                height: 100.0,
            };
            session.request_view(bounds);
            drain_foreground(&mut session);
            {
                let stable = session.stable.as_mut().unwrap();
                stable
                    .submit_next(session.client.as_mut().unwrap())
                    .unwrap();
            }
            drain_foreground(&mut session);
            assert!(session.stable.as_ref().unwrap().current_ready);
            session.stable.as_mut().unwrap().retain_only_cover_entries();
            let owner = session.cover.as_ref().unwrap().regions()[0]
                .scene
                .owner_id();
            let external_scene =
                (mode == 1).then(|| session.cover.as_ref().unwrap().regions()[0].scene.clone());
            let external_metadata = (mode == 2).then(|| {
                session.cover.as_ref().unwrap().regions()[0]
                    .scene
                    .metadata_handle()
                    .clone()
            });
            let remaining = session
                .client
                .as_ref()
                .unwrap()
                .foreground_resident_remaining()
                .unwrap();
            let slack = 1024;
            assert!(remaining > slack);
            let blocker = session
                .client
                .as_ref()
                .unwrap()
                .reserve_foreground_resident_bytes(remaining - slack)
                .unwrap();
            let before = session.stable.as_ref().unwrap().retirements();
            {
                let stable = session.stable.as_mut().unwrap();
                stable
                    .submit_next(session.client.as_mut().unwrap())
                    .unwrap();
            }
            drain_foreground(&mut session);
            if mode == 0 {
                assert!(
                    session.stable.as_ref().unwrap().retirements() > before,
                    "internal aliases must retire atomically to admit exact detail"
                );
                assert_ne!(
                    session.cover.as_ref().unwrap().regions()[0]
                        .scene
                        .owner_id(),
                    owner
                );
            } else {
                assert_eq!(session.stable.as_ref().unwrap().retirements(), before);
                assert!(session.stable.as_ref().unwrap().incomplete);
                assert_eq!(
                    session.cover.as_ref().unwrap().regions()[0]
                        .scene
                        .owner_id(),
                    owner,
                    "refusal must restore the incumbent cover"
                );
                assert_eq!(
                    session
                        .client
                        .as_ref()
                        .unwrap()
                        .foreground_resident_remaining(),
                    Some(slack),
                    "refusal must restore the original resident accounting"
                );
            }
            drop((blocker, external_scene, external_metadata));
        }
    });
}

#[test]
#[ignore = "requires explicit SC_UI_LIVE_CHECKPOINT and matching SC_UI_LIVE_SC"]
#[expect(
    clippy::too_many_lines,
    reason = "one witness accounts the actual owners and foreground operations"
)]
fn default_session_owners_admit_a_useful_foreground_tile_profile() {
    crate::with_local_shutdown(|workers| {
        let mut previous = Session::open_tracked(
            input("SC_UI_LIVE_CHECKPOINT"),
            Some(input("SC_UI_LIVE_SC")),
            &workers,
        )
        .unwrap();
        live_tests::await_session(&mut previous, |s| s.ready() && s.events.ready());
        let deadline = Instant::now() + Duration::from_secs(20);
        while !matches!(previous.console, crate::console::Attachment::Ready(_)) {
            previous.poll();
            previous.attach_console(&workers);
            assert!(Instant::now() < deadline, "previous Console did not attach");
            std::thread::yield_now();
        }
        let mut session = Session::open_tracked(
            input("SC_UI_LIVE_CHECKPOINT"),
            Some(input("SC_UI_LIVE_SC")),
            &workers,
        )
        .unwrap();
        live_tests::await_session(&mut session, |s| s.display.is_some() && s.events.ready());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            let events = session.client.as_mut().unwrap().poll();
            for event in events {
                match event {
                    sc_view::client::ClientEvent::Response { request, reply } => {
                        if !session.route_consumers(request, reply.clone()) {
                            session.apply(request, reply.unwrap());
                        }
                    }
                    sc_view::client::ClientEvent::Disconnected(error) => panic!("{error}"),
                }
            }
            session.prepare_console();
            if session.prepared_console.is_some() {
                break;
            }
            assert!(!session.disconnected, "{}", session.status);
            assert!(
                std::time::Instant::now() < deadline,
                "Console owners did not attach"
            );
            std::thread::yield_now();
        }
        assert!(
            session.scene.is_none(),
            "bootstrap must admit the pool before the first scene"
        );
        assert!(
            !workers.console_start_ready(),
            "previous parser must remain alive"
        );
        assert!(
            previous.scene.is_some(),
            "previous visible view must remain present"
        );
        let limits = session
            .client
            .as_ref()
            .unwrap()
            .negotiated_limits()
            .unwrap()
            .clone();
        assert_eq!(limits, Limits::default());
        let deadline = Instant::now() + Duration::from_secs(20);
        while !session.client.as_ref().unwrap().foreground_install_ready() {
            for event in session.client.as_mut().unwrap().poll() {
                match event {
                    sc_view::client::ClientEvent::Response { request, reply } => {
                        if !session.route_consumers(request, reply.clone()) {
                            session.apply(request, reply.unwrap());
                        }
                    }
                    sc_view::client::ClientEvent::Disconnected(error) => panic!("{error}"),
                }
            }
            assert!(
                Instant::now() < deadline,
                "foreground requests did not retire"
            );
            std::thread::yield_now();
        }
        assert!(
            session.events.pending().is_none(),
            "bootstrap must route the terminal event"
        );
        let client = session.client.as_mut().unwrap();
        let fixed = client.retained_bytes();
        let (profile, _bookkeeping) = tiles::real_session_profile(client).unwrap();
        assert!(profile.max_records > 1);
        eprintln!(
            "default-profile fixed={fixed} P={} R={} H={} max_records={}",
            profile.resident + profile.headroom,
            profile.resident,
            profile.headroom,
            profile.max_records
        );
        drop(previous);
        let deadline = Instant::now() + Duration::from_secs(20);
        while !workers.console_start_ready() {
            assert!(Instant::now() < deadline, "previous parser did not retire");
            std::thread::yield_now();
        }
        let before = session.client.as_ref().unwrap().retained_bytes();
        session.attach_console(&workers);
        assert!(matches!(
            session.console,
            crate::console::Attachment::Ready(_)
        ));
        assert_eq!(
            session.client.as_ref().unwrap().retained_bytes(),
            before,
            "starting the parser must reuse the prepaid owners"
        );
        let client = session.client.as_mut().unwrap();
        session
            .events
            .drive(client, Instant::now() + Duration::from_secs(1));
        let pending = session
            .events
            .pending()
            .expect("observations must use prepaid foreground capacity");
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let events = session.client.as_mut().unwrap().poll();
            let mut completed = false;
            for event in events {
                match event {
                    sc_view::client::ClientEvent::Response { request, reply }
                        if request == pending.request =>
                    {
                        assert!(session.route_observations(request, reply));
                        completed = true;
                    }
                    sc_view::client::ClientEvent::Response { .. } => {}
                    sc_view::client::ClientEvent::Disconnected(error) => panic!("{error}"),
                }
            }
            if completed {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "pooled observations did not complete"
            );
            std::thread::yield_now();
        }
        assert!(session.events.pending().is_none());
        assert!(
            matches!(&session.events, crate::events::Attachment::Ready(events)
            if matches!(events.issue, crate::events::Issue::None)),
            "pooled projection must succeed"
        );
        let status = session
            .client
            .as_mut()
            .unwrap()
            .submit(&Request::SessionStatus(sc_view::request::SessionStatus {}))
            .expect("normal status submission must use the released foreground gate");
        let mut metrics = crate::metrics::State::Pending;
        metrics.project(session.client.as_ref().unwrap(), Some("[]"));
        assert!(
            matches!(metrics, crate::metrics::State::Pending),
            "busy foreground work must defer metrics projection"
        );
        session.request_history(false);
        assert!(
            !session.history.refused,
            "a busy gate must retain the History request"
        );
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let events = session.client.as_mut().unwrap().poll();
            let completed = events.iter().any(|event| {
                matches!(event,
                sc_view::client::ClientEvent::Response { request, .. } if *request == status)
            });
            drop(events);
            if completed {
                break;
            }
            assert!(Instant::now() < deadline, "status did not complete");
            std::thread::yield_now();
        }
        session
            .client
            .as_mut()
            .unwrap()
            .finish_tile_pooled(status)
            .unwrap();
        metrics.project(session.client.as_ref().unwrap(), Some("[]"));
        assert!(
            matches!(metrics, crate::metrics::State::Available(_)),
            "metrics projection must use foreground capacity after the gate opens"
        );
        session.ensure_history();
        assert!(
            session.history.pending.is_some(),
            "History intent must retry after the gate opens"
        );
        let history = session.history.pending.unwrap().0;
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let events = session.client.as_mut().unwrap().poll();
            let mut complete = false;
            for event in events {
                match event {
                    sc_view::client::ClientEvent::Response { request, reply }
                        if request == history =>
                    {
                        assert!(session.route_history(request, reply));
                        complete = true;
                    }
                    sc_view::client::ClientEvent::Disconnected(error) => panic!("{error}"),
                    sc_view::client::ClientEvent::Response { .. } => {}
                }
            }
            if complete {
                break;
            }
            assert!(Instant::now() < deadline, "History retry did not complete");
            std::thread::yield_now();
        }
        session
            .client
            .as_mut()
            .unwrap()
            .retry_foreground_settlement()
            .unwrap();
        let key = session.display.unwrap().key;
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let (crate::console::Attachment::Ready(console), Some(client)) =
                (&mut session.console, &mut session.client)
            {
                console.poll(client, Some(key));
                if console.available() {
                    break;
                }
            }
            for event in session.client.as_mut().unwrap().poll() {
                match event {
                    sc_view::client::ClientEvent::Response { request, reply } => {
                        assert!(
                            session.route_console(request, reply),
                            "unexpected Console response"
                        );
                    }
                    sc_view::client::ClientEvent::Disconnected(error) => panic!("{error}"),
                }
            }
            session
                .client
                .as_mut()
                .unwrap()
                .retry_foreground_settlement()
                .unwrap();
            assert!(
                Instant::now() < deadline,
                "Console catalog was not admitted from resident capacity"
            );
            std::thread::yield_now();
        }
    });
}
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
