use super::*;
use std::time::{Duration, Instant};

fn await_ready(session: &mut Session, properties: bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        session.poll();
        if session.ready() && (!properties || session.inspection.properties.is_some()) {
            return;
        }
        assert!(!session.disconnected, "{}", session.status);
        assert!(
            Instant::now() < deadline,
            "source fit timeout: {}",
            session.status
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
#[ignore = "requires explicit SC_UI_FIT_CHECKPOINT source20 and matching SC_UI_FIT_SC"]
#[allow(
    clippy::too_many_lines,
    reason = "one owned source session proves accepted replies cannot cross selection, request or display authority"
)]
fn source_properties_reject_stale_selection_request_connection_display_and_expiry() {
    let input = |name| {
        std::env::var_os(name)
            .unwrap_or_else(|| panic!("explicit {name} required"))
            .into()
    };
    crate::with_local_shutdown(|workers| {
        let mut session = Session::open_tracked(
            input("SC_UI_FIT_CHECKPOINT"),
            Some(input("SC_UI_FIT_SC")),
            &workers,
        )
        .unwrap();
        await_ready(&mut session, false);
        let key = session.displayed_key().unwrap();
        let selected = ObjectRef {
            key,
            object: sc_view::ObjectId {
                kind: sc_view::ObjectKind::Instance,
                raw: 0,
            },
        };
        session.select(vec![selected]);
        session.poll();
        let request = session
            .inspection
            .property_request
            .expect("properties request was not submitted");
        await_ready(&mut session, true);
        let page = session.inspection.properties.clone().unwrap();
        assert_eq!(session.inspection.full_bounds, Some([460, 0, 1840, 2720]));
        assert!(
            session.client.as_ref().unwrap().cached(request).is_none(),
            "properties kept a second cache owner"
        );
        let display = session.display.unwrap();
        for case in 0..12 {
            session.inspection.select(key, vec![selected]);
            session.inspection.property_request = Some(request);
            session.inspection.rows = None;
            match case {
                0 => session.inspection.selected[0].object.raw = 1,
                1 => session.inspection.selected[0].object.kind = sc_view::ObjectKind::Pin,
                2 => session.inspection.selected[0].key.session.0[0] ^= 1,
                3 => session.inspection.selected[0].key.design += 1,
                4 => session.inspection.selected[0].key.generation += 1,
                5 => session.inspection.selected[0].key.epoch += 1,
                6 => session.inspection.selected[0].key.revision += 1,
                7 => session.inspection.property_request = Some(RequestId(request.0 + 100)),
                8 => session.display.as_mut().unwrap().connection += 1,
                9 => session.display.as_mut().unwrap().generation += 1,
                10 => session.display.as_mut().unwrap().key.epoch += 1,
                _ => session.inspection.select(key, vec![]),
            }
            session.apply(request, ViewReply::Properties(page.clone()));
            assert!(
                session.inspection.properties.is_none(),
                "late reply installed properties for case {case}"
            );
            assert!(
                session.inspection.full_bounds.is_none(),
                "late reply changed fit for case {case}"
            );
            assert!(
                session.fit_target.is_none(),
                "late reply scheduled fitting for case {case}"
            );
            session.display = Some(display);
        }
        // Restore an accepting control between the rejection cases and expiry.
        session.inspection.select(key, vec![selected]);
        session.inspection.property_request = Some(request);
        session.apply(request, ViewReply::Properties(page.clone()));
        assert_eq!(session.inspection.full_bounds, Some([460, 0, 1840, 2720]));
        session.expire_display("explicit fit expiry".into());
        session.apply(request, ViewReply::Properties(page.clone()));
        assert!(!session.inspection_available());
        assert!(session.inspection.properties.is_none());
        assert!(session.inspection.full_bounds.is_none());
        assert!(session.fit_target.is_none());
        session.disconnect();
        session.apply(request, ViewReply::Properties(page));
        assert!(session.inspection.properties.is_none());
        assert!(session.inspection.full_bounds.is_none());
        assert!(session.fit_target.is_none());
    });
}
