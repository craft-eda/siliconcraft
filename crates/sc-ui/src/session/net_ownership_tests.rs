//! Opt-in real-source acceptance uses the normal managed server and client.
use super::*;
use sc_view::{ObjectKind, response::EndpointGeometry};
use std::time::{Duration, Instant};

fn wait_for(session: &mut Session, mut ready: impl FnMut(&Session) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !ready(session) {
        session.poll();
        assert!(!session.disconnected, "{}", session.status);
        assert!(Instant::now() < deadline, "timed out: {}", session.status);
        std::thread::sleep(Duration::from_millis(1));
    }
}
fn wait_net(session: &mut Session) -> RequestId {
    let mut accepted = None;
    wait_for(session, |session| {
        if let Some(id) = session.inspection.net_request {
            accepted = Some(id);
        }
        // Compare the net owner only after the independent observation request
        // has completed; its raw/cache credit is not part of the net baseline.
        session.inspection.net.is_some() && session.events.pending().is_none()
    });
    accepted.expect("real net request was never submitted")
}

#[test]
#[ignore = "requires SC_UI_OWNERSHIP_CHECKPOINT and SC_UI_OWNERSHIP_SC real source inputs"]
#[allow(
    clippy::too_many_lines,
    reason = "one real session checks ownership across continuation and selection transitions"
)]
fn real_checkpoint_net_cache_ownership_follows_ui_continuation_endpoint_and_selection() {
    crate::with_local_shutdown(|workers| real_checkpoint_ownership(&workers));
}
#[allow(
    clippy::too_many_lines,
    reason = "real source ownership transitions share one session"
)]
fn real_checkpoint_ownership(workers: &crate::SessionWorkers) {
    let checkpoint = std::env::var_os("SC_UI_OWNERSHIP_CHECKPOINT")
        .expect("explicit source checkpoint is required");
    let executable =
        std::env::var_os("SC_UI_OWNERSHIP_SC").expect("explicit matching service is required");
    let mut session =
        Session::open_tracked(checkpoint.into(), Some(executable.into()), workers).unwrap();
    wait_for(&mut session, Session::ready);
    session.limits.page_client_request = 2;
    session.browse(Browse::Search("clk".into()));
    wait_for(&mut session, |s| {
        s.inspection.rows.is_some() && s.events.ready() && s.events.pending().is_none()
    });
    let rows = session.inspection.rows.as_ref().unwrap();
    let net = ObjectRef {
        key: rows.key,
        object: rows
            .data
            .iter()
            .find(|row| row.name == "clk" && row.object.kind == ObjectKind::Net)
            .expect("real source clk net")
            .object,
    };
    let scene = session.scene.clone().unwrap();
    let tile_request = session.proof.as_ref().unwrap().0;
    let baseline = session.client.as_ref().unwrap().retained_bytes();
    session.select(vec![net]);
    let first = wait_net(&mut session);
    let first_page = session.inspection.net.as_ref().unwrap();
    assert_eq!(first_page.data.total_endpoints, 5);
    assert_eq!(first_page.data.endpoints.len(), 2);
    assert_eq!(first_page.data.omitted_endpoints, 3);
    assert!(first_page.next.is_some());
    assert!(
        session.client.as_ref().unwrap().cached(first).is_none(),
        "accepted net page still has client cache ownership"
    );
    assert!(
        session.client.as_ref().unwrap().retained_bytes() > baseline,
        "displayed page lost its byte credit"
    );
    session.inspection.next_net_page();
    assert_eq!(
        session.client.as_ref().unwrap().retained_bytes(),
        baseline,
        "UI continuation retained the old charged page"
    );
    let second = wait_net(&mut session);
    assert_ne!(first, second);
    let second_page = session.inspection.net.as_ref().unwrap();
    assert_eq!(second_page.data.omitted_endpoints, 3);
    let endpoint = ObjectRef {
        key: second_page.key,
        object: second_page.data.endpoints[0].object,
    };
    let geometry = second_page.data.endpoints[0].geometry;
    assert!(session.client.as_ref().unwrap().cached(second).is_none());
    session.select(vec![endpoint]);
    assert!(session.inspection.net.is_none());
    assert_eq!(session.inspection.endpoint, Some((endpoint, geometry)));
    let EndpointGeometry::Available { bounds, .. } = geometry else {
        panic!("source CLK endpoint geometry missing");
    };
    assert_eq!(session.inspection.full_bounds, Some(bounds));
    assert_eq!(
        session.client.as_ref().unwrap().retained_bytes(),
        baseline,
        "UI endpoint selection retained the charged page"
    );
    session.select(vec![net]);
    let third = wait_net(&mut session);
    assert!(session.client.as_ref().unwrap().cached(third).is_none());
    session.select(vec![]);
    assert!(session.inspection.net.is_none());
    assert!(session.inspection.endpoint.is_none());
    assert_eq!(
        session.client.as_ref().unwrap().retained_bytes(),
        baseline,
        "change of selection retained the charged page"
    );
    session.select(vec![net]);
    session.drive();
    let rejected = session
        .inspection
        .net_request
        .expect("next real net request");
    let deadline = Instant::now() + Duration::from_secs(2);
    let reply = loop {
        let mut events = session.client.as_mut().unwrap().poll();
        if let Some(event) = events.pop() {
            assert_eq!(events.len(), 0);
            let ClientEvent::Response { request, reply } = event else {
                panic!("unexpected disconnect");
            };
            assert_eq!(request, rejected);
            break reply.unwrap();
        }
        assert!(Instant::now() < deadline, "missing superseded net reply");
        std::thread::sleep(Duration::from_millis(1));
    };
    assert!(session.client.as_ref().unwrap().cached(rejected).is_some());
    session.inspection.select(net.key, vec![]); // A completed reply can lose its selection before application.
    session.apply(rejected, reply);
    assert!(session.inspection.net.is_none());
    assert!(
        session.client.as_ref().unwrap().cached(rejected).is_none(),
        "rejected net reply retained cache ownership"
    );
    assert_eq!(
        session.client.as_ref().unwrap().retained_bytes(),
        baseline,
        "rejected net reply retained its page credit"
    );
    let client = session.client.as_ref().unwrap();
    assert!(
        client.cached(tile_request).is_some(),
        "net ownership transfer evicted the scene reply"
    );
    assert_eq!(scene.key(), net.key);
    let (id, proof) = session.proof.as_ref().unwrap();
    assert!(
        client.accept(session.display.as_ref().unwrap(), *id, proof),
        "net ownership transfer invalidated the retained scene"
    );
}
