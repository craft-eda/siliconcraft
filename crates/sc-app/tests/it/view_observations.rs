//! Actual command progress and policy receipts over the queued Session query.
#![cfg(unix)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::disallowed_methods,
    reason = "bounded service fixtures"
)]
use super::common;
use sc_api::{
    command::{Command, CommandKind, CommandMeta, Registry as _, Stability},
    diag::{Diagnostic, Severity},
    event::{EventBuf, TaskKey},
};
use sc_app::view::serving::{ServeConfig, serve_commands};
use sc_kernel::Ctx;
use sc_view::{
    frame::{Frame, FrameHeader, FrameKind, HEADER_BYTES, encode_frame},
    limits::Limits,
    observation::{
        DiagnosticDisposition, DiagnosticOrigin, ObservationBody, ObservationPage,
        ObservedStepState,
    },
};
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    os::unix::{fs::PermissionsExt, net::UnixStream},
    sync::{Arc, Condvar, Mutex},
    time::Duration,
};

const SECRET: &str = "secret_input_name_private /absolute/private/path";
#[derive(Default)]
struct Gate {
    state: Mutex<(bool, bool)>,
    changed: Condvar,
}
struct Held(Arc<Gate>);
#[derive(serde::Deserialize, schemars::JsonSchema)]
struct Params {}
impl Command<Ctx> for Held {
    type Params = Params;
    type Output = String;
    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "observe.held",
            "Hold a real root job.",
            CommandKind::Query,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_stub_help()
    }
    fn run(&self, ctx: &mut Ctx, _: Params) -> Result<String, Diagnostic> {
        ctx.env.job.set_total(10);
        ctx.env.job.charge(3)?;
        ctx.env.job.child(None).charge(5)?;
        ctx.env.emit(
            Diagnostic::new(sc_api::diag::API0005, SECRET)
                .with_payload(json!({"path":SECRET,"token":SECRET})),
        );
        let mut source = EventBuf::default();
        source.diag(None, Diagnostic::new(sc_api::diag::API0005, SECRET));
        source.diag(
            Some(TaskKey(7)),
            Diagnostic::new(sc_api::diag::API0005, SECRET),
        );
        ctx.env.events.append(source);
        let mut state = self.0.state.lock().unwrap();
        state.0 = true;
        self.0.changed.notify_all();
        while !state.1 {
            state = self.0.changed.wait(state).unwrap();
        }
        Ok(SECRET.into())
    }
}
fn send(socket: &mut UnixStream, id: u64, method: &str, params: &Value) {
    socket.write_all(&encode_frame(&Frame {kind:FrameKind::Json,request_id:id,
        payload:serde_json::to_vec(&json!({"jsonrpc":"2.0","id":id.to_string(),"method":method,"params":params})).unwrap()},&Limits::default()).unwrap()).unwrap();
}
fn receive(socket: &mut UnixStream) -> (u64, Value) {
    let mut header = [0; HEADER_BYTES];
    socket.read_exact(&mut header).unwrap();
    let header = FrameHeader::decode(&header, &Limits::default()).unwrap();
    let mut payload = vec![0; header.payload_bytes];
    socket.read_exact(&mut payload).unwrap();
    (header.request_id, serde_json::from_slice(&payload).unwrap())
}
fn observe(socket: &mut UnixStream, id: u64, session: &Value) -> ObservationPage {
    send(
        socket,
        id,
        "observations_query",
        &json!({"session":session,"after":0,"limit":100}),
    );
    let (actual, value) = receive(socket);
    assert_eq!(actual, id, "{value}");
    serde_json::from_value(value["result"].clone()).unwrap()
}

#[test]
fn observation_progress_precedes_command_return() {
    exercise("warn", false);
}
#[test]
fn observation_policy_and_boundary_receipts_are_once() {
    for (policy, deny) in [("allow", false), ("deny", false), ("", true)] {
        exercise(policy, deny);
    }
}
#[test]
fn observation_safe_projection_never_copies_input_text() {
    exercise("warn", false);
}

#[allow(
    clippy::too_many_lines,
    reason = "one gated command proves live progress, safe preview/finality and unchanged complete terminal report"
)]
fn exercise(policy: &str, deny_warnings: bool) {
    let directory = tempfile::Builder::new()
        .prefix("sco-")
        .tempdir_in("/tmp")
        .unwrap();
    let run = directory.path().join("discovery");
    std::fs::create_dir(&run).unwrap();
    std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o700)).unwrap();
    let checkpoint = directory.path().join("input.sckpt");
    sc_db::checkpoint::write(
        &sc_db::Db::new(),
        sc_db::checkpoint::CheckpointHash::root(b"observation"),
        &sc_app::store::tool_version(&common::build(), &sc_worker::Workers::default()),
        sc_api::fact::FactSet::new(),
        &checkpoint,
    )
    .unwrap();
    let source = std::fs::read(&checkpoint).unwrap();
    let gate = Arc::new(Gate::default());
    let registry = common::registry_with(|r| r.add(Box::new(Held(Arc::clone(&gate)))));
    let (config, _) =
        ServeConfig::resolve(sc_view::limits::LimitConfig::default(), Some(1), Some(1)).unwrap();
    let (server, _) = serve_commands(
        &checkpoint,
        &run,
        config,
        registry,
        common::opts(),
        None,
        None,
    )
    .unwrap();
    let mut socket = UnixStream::connect(run.join("session.sock")).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    send(
        &mut socket,
        1,
        "hello",
        &json!({"version":{"major":1,"minor":10}}),
    );
    let (_, hello) = receive(&mut socket);
    assert_eq!(
        hello["result"]["status"]["capabilities"]["observations"],
        true
    );
    let session = hello["result"]["status"]["session"].clone();
    let key = hello["result"]["status"]["key"].clone();
    let mut overrides = json!({"diag.deny_warnings":deny_warnings});
    if !policy.is_empty() {
        overrides["diag.policy"] = json!({"API0005":policy});
    }
    send(
        &mut socket,
        2,
        "command_request",
        &json!({"expected":key,"registry_id":"observe.held","params":{},"knob_overrides":overrides}),
    );
    {
        let mut state = gate.state.lock().unwrap();
        while !state.0 {
            let waited = gate
                .changed
                .wait_timeout(state, Duration::from_secs(10))
                .unwrap();
            assert!(!waited.1.timed_out(), "command did not enter");
            state = waited.0;
        }
    }
    let current = observe(&mut socket, 3, &session);
    assert_eq!(
        (
            current.current.progress.done,
            current.current.progress.total
        ),
        (3, 10)
    );
    assert_eq!(current.current.state, ObservedStepState::Running);
    assert_eq!(current.current.step.as_deref(), Some("observe.held.s1"));
    assert_eq!(current.last_sequence, 3); // BeginAttempt, root Progress, root preview.
    assert_eq!(current.records.len(), 3);
    let ObservationBody::DiagnosticPreview {
        diagnostic: preview,
    } = &current.records[2].body
    else {
        panic!("missing root preview")
    };
    assert_eq!(
        (preview.id.origin, preview.id.task, preview.id.seq),
        (DiagnosticOrigin::Env, None, 0)
    );
    gate.state.lock().unwrap().1 = true;
    gate.changed.notify_all();
    let (id, terminal) = receive(&mut socket);
    assert_eq!(id, 2);
    let final_page = observe(&mut socket, 4, &session);
    let finals = final_page
        .records
        .iter()
        .filter_map(|r| match &r.body {
            ObservationBody::AcceptedDiagnostic {
                diagnostic,
                disposition,
                final_severity,
            } => Some((diagnostic, *disposition, *final_severity)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(finals.len(), 3);
    assert_eq!(finals[0].0.id, preview.id);
    assert_eq!((finals[1].0.id.task, finals[1].0.id.seq), (None, 1));
    assert_eq!(
        (finals[2].0.id.task, finals[2].0.id.seq),
        (Some(TaskKey(7)), 0)
    );
    for (diagnostic, disposition, severity) in &finals {
        assert_eq!(diagnostic.code, "API0005");
        assert_eq!(diagnostic.declared_severity, Severity::Warning);
        assert!(
            diagnostic
                .summary
                .as_ref()
                .is_some_and(|s| !s.contains("secret"))
        );
        if policy == "allow" {
            assert_eq!(
                (*disposition, *severity),
                (DiagnosticDisposition::Suppressed, None)
            );
        } else {
            assert_eq!(
                (*disposition, *severity),
                (
                    DiagnosticDisposition::Reported,
                    Some(if policy == "deny" || deny_warnings {
                        Severity::Error
                    } else {
                        Severity::Warning
                    })
                )
            );
        }
    }
    assert!(
        !serde_json::to_string(&final_page)
            .unwrap()
            .contains("secret_input")
    );
    assert!(
        !serde_json::to_string(&final_page)
            .unwrap()
            .contains("absolute/private")
    );
    let rejected = policy == "deny" || deny_warnings;
    assert_eq!(
        terminal["result"]["outcome"],
        if rejected { "rejected" } else { "accepted" }
    );
    assert_eq!(
        final_page.current.state,
        if rejected {
            ObservedStepState::Failed
        } else {
            ObservedStepState::Ok
        }
    );
    if !rejected {
        assert!(terminal.to_string().contains(SECRET));
    }
    assert_eq!(source, std::fs::read(&checkpoint).unwrap());
    drop(socket);
    server.shutdown();
    server.join().unwrap();
}
