//! The slang worker as an [`sc_worker::Exchange`]: the request is the bundle, the response
//! is the slang exchange. Pure: no process is started here.

use sc_api::diag::{Diagnostic, Location};
use sc_worker::{Budgets, Outcome, Request, Response};
use serde_json::json;

use crate::codes::{SLANG_ERROR, SLANG_FAILED, SLANG_NOTE, SLANG_WARNING};
use crate::exchange::model::{DiagSeverity, Exchange};
use crate::exchange::read::read;

/// The name of the request file in the job directory.
const BUNDLE_FILE: &str = "bundle.json";
/// The name of the file the worker writes.
const EXCHANGE_FILE: &str = "exchange.json";
/// How many bytes of the end of standard error a failure reports.
const STDERR_TAIL: usize = 2048;

/// The input of an elaboration: the canonical bytes of the request bundle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlangInput {
    /// The bytes of [`bundle`](crate::exchange::bundle::bundle).
    pub bundle: Vec<u8>,
}

/// The answer of an elaboration.
#[derive(Clone, Debug, PartialEq)]
pub struct Elaborated {
    /// The elaborated design.
    pub exchange: Exchange,
    /// The diagnostics of slang as diagnostics of this program.
    pub diags: Vec<Diagnostic>,
}

/// The kind of job that runs the slang worker.
#[derive(Clone, Copy, Debug, Default)]
pub struct SlangExchange;

impl sc_worker::Exchange for SlangExchange {
    type Input = SlangInput;
    type Output = Elaborated;

    #[allow(clippy::unnecessary_literal_bound)]
    fn worker(&self) -> &str {
        "slang"
    }

    /// slang has no conflict budget; its limits are in the bundle, so `budgets` is ignored.
    fn request(&self, input: &SlangInput, _budgets: Budgets) -> Result<Request, Diagnostic> {
        Ok(Request {
            args: ["--request", BUNDLE_FILE, "--out", EXCHANGE_FILE]
                .map(String::from)
                .to_vec(),
            stdin: Vec::new(),
            files: vec![(BUNDLE_FILE.to_owned(), input.bundle.clone())],
            outputs: vec![EXCHANGE_FILE.to_owned()],
        })
    }

    fn response(
        &self,
        _input: &SlangInput,
        resp: Response,
    ) -> Result<Outcome<Elaborated>, Diagnostic> {
        if resp.exit != 0 {
            return Err(failed(resp.exit, &resp.stderr, "slang worker failed"));
        }
        let Some(bytes) = resp.files.get(EXCHANGE_FILE) else {
            return Err(failed(
                0,
                &resp.stderr,
                "slang worker wrote no exchange file",
            ));
        };
        let exchange = read(bytes)?;
        let diags = exchange
            .diags
            .iter()
            .map(|d| {
                let (code, mk): (_, fn(_, String) -> Diagnostic) = match d.severity {
                    DiagSeverity::Error => (SLANG_ERROR, Diagnostic::error),
                    DiagSeverity::Warning => (SLANG_WARNING, Diagnostic::warning),
                    DiagSeverity::Note => (SLANG_NOTE, Diagnostic::note),
                };
                let mut diag = mk(code, d.msg.clone()).with_payload(json!({"slang": d.name}));
                if let Some(s) = &d.span {
                    // `read` checked the file index.
                    let file = usize::try_from(s.file)
                        .ok()
                        .and_then(|f| exchange.files.get(f))
                        .map(|f| f.path.clone())
                        .unwrap_or_default();
                    diag = diag.at(Location::Span {
                        file,
                        start: s.start,
                        end: s.end,
                    });
                }
                diag
            })
            .collect();
        Ok(Outcome::Done(Elaborated { exchange, diags }))
    }
}

fn failed(exit: i32, stderr: &[u8], what: &str) -> Diagnostic {
    let start = stderr.len().saturating_sub(STDERR_TAIL);
    let tail = String::from_utf8_lossy(&stderr[start..]);
    let tail = tail.trim();
    Diagnostic::error(SLANG_FAILED, format!("{what} (exit code {exit}): {tail}"))
        .with_payload(json!({"exit": exit, "stderr": tail}))
}
