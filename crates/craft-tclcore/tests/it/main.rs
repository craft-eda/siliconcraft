//! The sandbox of `craft-tclcore`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test code"
)]

mod coverage;
mod sandbox;

use craft_tclcore::{Core, HostCommand, Interp, Limits, STACK_BYTES, Sandbox, Value, run_on_stack};

/// The context of the test commands: what they recorded.
#[derive(Default)]
pub struct Rec {
    pub seen: Vec<String>,
}

type I = Interp<Core<Rec>>;

#[allow(clippy::unnecessary_wraps, reason = "the signature of a Tcl command")]
fn cmd_rec(interp: &mut I, argv: &[Value]) -> craft_tclcore::MoltResult {
    let words: Vec<&str> = argv[1..].iter().map(Value::as_str).collect();
    interp.context_mut().host.seen.push(words.join(" "));
    Ok(Value::empty())
}

fn cmd_fail(_: &mut I, _: &[Value]) -> craft_tclcore::MoltResult {
    Err(craft_tclcore::Exception::molt_err2(
        Value::from(vec![Value::from("UPF"), Value::from("T1")]),
        Value::from("it failed"),
    ))
}

const COMMANDS: &[HostCommand<Rec>] = &[
    HostCommand {
        name: "rec",
        run: cmd_rec,
    },
    HostCommand {
        name: "fail",
        run: cmd_fail,
    },
];

/// Runs `text` in a plain sandbox on a thread of its own stack; gives the result and what the
/// commands recorded.
pub fn run(text: &str) -> (Result<String, craft_tclcore::TclError>, Vec<String>) {
    run_with(text, Limits::default())
}

#[allow(clippy::missing_panics_doc, reason = "a test helper")]
pub fn run_with(
    text: &str,
    limits: Limits,
) -> (Result<String, craft_tclcore::TclError>, Vec<String>) {
    let text = text.to_owned();
    run_on_stack(limits.stack_bytes.max(STACK_BYTES), move || {
        let mut sb = Sandbox::new(Rec::default(), COMMANDS, limits);
        let r = sb.run(&text).map(|v| v.as_str().to_owned());
        (r, sb.into_host().seen)
    })
    .unwrap()
}
