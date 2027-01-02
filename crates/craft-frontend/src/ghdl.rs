//! The GHDL worker as an [`craft_worker::Exchange`]: the request is the VHDL bundle, the
//! response is the canonical exchange (`sc-slang-exchange` version 1). Pure: no process is
//! started here.

use craft_api::diag::{Code, Diagnostic, Location};
use craft_ghdl::{EXCHANGE_FILE, RequestInput, WORKER, worker_request};
use craft_worker::{Budgets, Outcome, Request, Response, WorkerEnv};
use serde_json::json;

use crate::codes::{
    GHDL_ERROR, GHDL_FAILED, GHDL_NOTE, GHDL_WARNING, NO_SANDBOX, VHDL_ENUM_BINARY,
    VHDL_HIER_TOO_DEEP, VHDL_NO_TOP,
};
use crate::exchange::MAX_EXCHANGE_BYTES;
use crate::exchange::model::DiagSeverity;
use crate::exchange::read::{read, too_large};
use crate::rtl::Rtl;
use crate::sandbox::{self, Sandbox};
use crate::slang::Elaborated;
use crate::vhdl::VhdlOptions;

/// How many bytes of the end of standard error a failure reports.
const STDERR_TAIL: usize = 2048;

/// Exit code of the worker when it cannot deny itself file access (Landlock or seccomp).
const EXIT_NO_SANDBOX: i32 = 4;

/// The input of a VHDL elaboration: the canonical bytes of the GHDL request bundle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GhdlInput {
    /// The canonical bytes of the request bundle (`sc-ghdl-request` version 1).
    pub bundle: Vec<u8>,
}

/// The kind of job that runs the GHDL worker.
#[derive(Clone, Copy, Debug, Default)]
pub struct GhdlExchange {
    /// The file sandbox that the worker may use.
    pub sandbox: Sandbox,
}

impl craft_worker::Exchange for GhdlExchange {
    type Input = GhdlInput;
    type Output = Elaborated;

    #[allow(clippy::unnecessary_literal_bound)]
    fn worker(&self) -> &str {
        WORKER
    }

    /// GHDL has no conflict budget; its limits are in the bundle, so `budgets` is ignored.
    fn request(&self, input: &GhdlInput, _budgets: Budgets) -> Result<Request, Diagnostic> {
        let mut req = worker_request(&input.bundle, MAX_EXCHANGE_BYTES);
        sandbox::add(&mut req, self.sandbox);
        Ok(req)
    }

    fn response(
        &self,
        _input: &GhdlInput,
        resp: Response,
    ) -> Result<Outcome<Elaborated>, Diagnostic> {
        if resp.exit == EXIT_NO_SANDBOX {
            return Err(failed(
                NO_SANDBOX,
                resp.exit,
                &resp.stderr,
                "GHDL worker cannot deny itself file access",
            ));
        }
        if resp.exit != 0 {
            return Err(failed(
                GHDL_FAILED,
                resp.exit,
                &resp.stderr,
                "GHDL worker failed",
            ));
        }
        let note = sandbox::note("GHDL", self.sandbox, &resp)?;
        if let Some(size) = resp.too_large.get(EXCHANGE_FILE) {
            return Err(too_large(*size, MAX_EXCHANGE_BYTES));
        }
        let bytes = resp.files.get(EXCHANGE_FILE).map_or(&[][..], Vec::as_slice);
        let exchange = read(bytes)?;
        let diags = note
            .into_iter()
            .chain(exchange.diags.iter().map(|d| {
                let code = match d.severity {
                    DiagSeverity::Error => error_code(&d.name),
                    DiagSeverity::Warning => GHDL_WARNING,
                    DiagSeverity::Note => note_code(&d.name),
                };
                let mut diag =
                    Diagnostic::new(code, d.msg.clone()).with_payload(json!({"ghdl": d.name}));
                if let Some(s) = &d.span {
                    let file = usize::try_from(s.file)
                        .ok()
                        .and_then(|f| exchange.files.get(f))
                        .map(|f| f.path.clone())
                        .unwrap_or_default();
                    diag = diag.at(Location::Span {
                        file,
                        start: s.start.into(),
                        end: s.end.into(),
                    });
                }
                diag
            }))
            .collect();
        Ok(Outcome::Done(Elaborated { exchange, diags }))
    }
}

/// Maps a GHDL worker error diagnostic name to its single-meaning code.
fn error_code(name: &str) -> Code {
    match name {
        "NoTopEntity" => VHDL_NO_TOP,
        "HierarchyTooDeep" => VHDL_HIER_TOO_DEEP,
        _ => GHDL_ERROR,
    }
}

/// Maps a GHDL worker note diagnostic name to its single-meaning code.
fn note_code(name: &str) -> Code {
    match name {
        "EnumBinaryEncoding" => VHDL_ENUM_BINARY,
        _ => GHDL_NOTE,
    }
}

/// Builds the canonical GHDL request bundle for `rtl`, top entity names, generic overrides
/// and `options`.
#[must_use]
pub fn request(
    rtl: &Rtl,
    top: &[String],
    generics: &[(String, String)],
    options: &VhdlOptions,
) -> Vec<u8> {
    let sources: Vec<craft_ghdl::VhdlSource<'_>> = rtl
        .vhdl_sources()
        .into_iter()
        .map(|(library, path, text)| craft_ghdl::VhdlSource {
            library,
            path,
            text,
        })
        .collect();
    craft_ghdl::request(&RequestInput {
        sources: &sources,
        top,
        generics,
        options: &craft_ghdl::GhdlOptions {
            std: options.std.name(),
            relaxed: options.relaxed,
        },
    })
}

/// Elaborates `rtl` by running the pinned GHDL worker on the canonical request bundle.
///
/// # Errors
/// The diagnostic of the runner, `RTL0437` when the worker cannot deny itself file access,
/// `RTL0136` when the worker fails, an exchange check error (`RTL01xx`), or the diagnostics of
/// the exchange when one is an error. A run under seccomp adds the note `RTL0436` first.
pub fn elaborate(
    env: &WorkerEnv<'_>,
    rtl: &Rtl,
    top: &[String],
    generics: &[(String, String)],
    options: &VhdlOptions,
) -> Result<Elaborated, Vec<Diagnostic>> {
    let bundle = request(rtl, top, generics, options);
    elaborate_bundle(env, bundle)
}

/// Elaborates the pre-built GHDL request bundle bytes `bundle`.
///
/// # Errors
/// As [`elaborate`].
pub fn elaborate_bundle(
    env: &WorkerEnv<'_>,
    bundle: Vec<u8>,
) -> Result<Elaborated, Vec<Diagnostic>> {
    elaborate_bundle_in(env, bundle, Sandbox::Auto)
}

/// [`elaborate_bundle`] with the file sandbox `sandbox`: the tests of the seccomp path ask for
/// [`Sandbox::Seccomp`].
///
/// # Errors
/// As [`elaborate`].
pub fn elaborate_bundle_in(
    env: &WorkerEnv<'_>,
    bundle: Vec<u8>,
    sandbox: Sandbox,
) -> Result<Elaborated, Vec<Diagnostic>> {
    let input = GhdlInput { bundle };
    match craft_worker::run(
        env,
        &GhdlExchange { sandbox },
        &input,
        Budgets { conflicts: 0 },
        "elaborate-vhdl",
    ) {
        Err(d) => Err(vec![d]),
        Ok(Outcome::Done(done)) => {
            if done
                .diags
                .iter()
                .any(|d| d.severity() == craft_api::diag::Severity::Error)
            {
                Err(done.diags)
            } else {
                Ok(done)
            }
        }
        #[allow(
            clippy::unreachable,
            reason = "GhdlExchange::response never builds Exhausted"
        )]
        Ok(Outcome::Exhausted(_)) => unreachable!("the GHDL worker has no conflict budget"),
    }
}

fn failed(code: Code, exit: i32, stderr: &[u8], headline: &str) -> Diagnostic {
    let tail = if stderr.len() > STDERR_TAIL {
        &stderr[stderr.len() - STDERR_TAIL..]
    } else {
        stderr
    };
    let text = String::from_utf8_lossy(tail);
    let trimmed = text.trim();
    let msg = if trimmed.is_empty() {
        format!("{headline} (exit {exit})")
    } else {
        format!("{headline} (exit {exit}): {trimmed}")
    };
    Diagnostic::new(code, msg).with_payload(json!({"exit": exit}))
}
