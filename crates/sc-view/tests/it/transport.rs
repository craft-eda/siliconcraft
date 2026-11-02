//! Transport boundaries use literal argv, never a local shell.
#![cfg(unix)]
#![allow(clippy::unwrap_used, reason = "test fixtures")]
use sc_view::{error::ErrorKind, transport::RemoteTransport};

#[test]
fn remote_argv_quotes_each_remote_word_and_rejects_option_hosts() {
    let run = "/tmp/a b'c;$(touch bad)";
    let argv = RemoteTransport::ssh().argv("host", run).unwrap();
    assert_eq!(
        argv,
        [
            "ssh",
            "host",
            "'sc' 'rpc-proxy' '--' '/tmp/a b'\"'\"'c;$(touch bad)'"
        ]
    );
    let error = RemoteTransport::ssh()
        .argv("-oProxyCommand=bad", run)
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::InvalidParams);
    assert!(error.message.contains("host"));
}

#[test]
fn remote_run_path_that_looks_like_an_option_has_an_explicit_boundary() {
    assert_eq!(
        RemoteTransport::ssh().argv("host", "--help").unwrap(),
        ["ssh", "host", "'sc' 'rpc-proxy' '--' '--help'"]
    );
}

#[test]
fn custom_transport_has_one_whole_argument_run_placeholder() {
    let transport =
        RemoteTransport::new(vec!["relay".into(), "{host}".into(), "{run}".into()]).unwrap();
    assert_eq!(
        transport.argv("host", "a;$(b)").unwrap(),
        ["relay", "host", "a;$(b)"]
    );
    for argv in [
        vec!["relay", "prefix{run}"],
        vec!["relay", "{run}", "{run}"],
        vec!["relay"],
    ] {
        let error =
            RemoteTransport::new(argv.into_iter().map(str::to_owned).collect()).unwrap_err();
        assert_eq!(error.kind, ErrorKind::InvalidParams);
        assert!(error.message.contains("placeholder"));
    }
}

#[test]
fn injected_process_preserves_literal_argv_and_handles_exit_and_eof() {
    use std::io::{Read, Write};
    let template = RemoteTransport::new(vec![
        "sh".into(),
        "-c".into(),
        "printf '%s\\n' \"$1\"; cat".into(),
        "fixture".into(),
        "{run}".into(),
    ])
    .unwrap();
    let mut process = template.spawn("host", "a b';$(touch bad)").unwrap();
    process
        .input
        .as_mut()
        .unwrap()
        .write_all(b"wire bytes")
        .unwrap();
    process.input.take();
    let mut bytes = Vec::new();
    process.output.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, b"a b';$(touch bad)\nwire bytes");
    assert!(process.wait().unwrap().success());
    let template = RemoteTransport::new(vec![
        "sh".into(),
        "-c".into(),
        "exit 7".into(),
        "{run}".into(),
    ])
    .unwrap();
    let mut process = template.spawn("host", "literal").unwrap();
    assert_eq!(process.output.read(&mut [0; 1]).unwrap(), 0);
    assert_eq!(process.wait().unwrap().code(), Some(7));
}

#[test]
fn default_ssh_remote_command_survives_an_injected_posix_shell() {
    use std::{
        io::Write,
        process::{Command, Stdio},
    };
    let run = "/tmp/a b'c;$(printf INJECTED)";
    let argv = RemoteTransport::ssh().argv("fixture-host", run).unwrap();
    // A local process stands in for the remote shell. Its sc function records
    // received argv and echoes stdin, without making a remote connection.
    let script = format!("sc() {{ printf '%s\\n' \"$@\"; cat; }}; {}", argv[2]);
    let mut child = Command::new("sh")
        .args(["-c", &script])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"protocol bytes")
        .unwrap();
    let result = child.wait_with_output().unwrap();
    assert!(result.status.success(), "{:?}", result.stderr);
    assert_eq!(
        result.stdout,
        format!("rpc-proxy\n--\n{run}\nprotocol bytes").into_bytes()
    );
    assert_eq!(result.stderr, Vec::<u8>::new());
}

#[test]
fn relay_exits_on_socket_eof_with_input_still_open_and_copies_literal_bytes() {
    use std::{
        io::{Read, Write},
        os::unix::net::UnixStream,
        sync::mpsc,
        time::Duration,
    };
    let (mut input, source) = UnixStream::pair().unwrap();
    let (socket, mut peer) = UnixStream::pair().unwrap();
    let (done, result) = mpsc::channel();
    let thread = std::thread::Builder::new()
        .name("relay-fixture".into())
        .spawn(move || {
            let mut bytes = Vec::new();
            let outcome = sc_view::transport::relay(source, &mut bytes, socket);
            done.send((outcome, bytes)).unwrap();
        })
        .unwrap();
    input.write_all(b"{raw bytes};$(x)").unwrap();
    let mut bytes = [0; 16];
    peer.read_exact(&mut bytes).unwrap();
    assert_eq!(&bytes, b"{raw bytes};$(x)");
    peer.write_all(b"response\0bytes").unwrap();
    drop(peer);
    let (outcome, bytes) = result.recv_timeout(Duration::from_secs(5)).unwrap();
    outcome.unwrap();
    assert_eq!(bytes, b"response\0bytes");
    thread.join().unwrap();
    drop(input);
}
