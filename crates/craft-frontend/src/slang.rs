//! The slang worker as an [`craft_worker::Exchange`]: the request is the bundle, the response
//! is the slang exchange. Pure: no process is started here.

use craft_api::diag::{Diagnostic, Location};
use craft_worker::{Budgets, Outcome, Request, Response, WorkerEnv};
use serde_json::json;

use crate::codes::{
    CELL_NO_PINS, CELL_PARAMS, COMPAT_APPLIED, COND_UNKNOWN, HIER_REF, IFACE_ALIAS, IFACE_GENERIC,
    IFACE_IN_IFACE, IFACE_NO_MODPORT, IFACE_OF_IFACE, INCLUDE_CHAIN, INCLUDE_OUTSIDE,
    INVALID_NO_ERROR, NO_SANDBOX, SLANG_CUT, SLANG_ERROR, SLANG_FAILED, SLANG_NOTE, SLANG_WARNING,
    SYNTHESIS_DEFINE_APPLIED, TRANSLATE_OFF_APPLIED, UNKNOWN_CASE, UNKNOWN_TWO_STATE,
    USE_BEFORE_DECLARE, WORKER_CANNOT,
};
use crate::exchange::MAX_EXCHANGE_BYTES;
use crate::exchange::bundle::SlangOptions;
use crate::exchange::model::{DiagSeverity, Exchange};
use crate::exchange::read::{read, too_large};
use crate::rtl::{FileKind, Rtl};
use crate::sandbox::{self, Sandbox};

use craft_slang::{
    AST_JSON_FILE, EXCHANGE_FILE, MAX_AST_JSON_BYTES, RequestInput, WORKER, ast_json_request,
    worker_request,
};

/// How many bytes of the end of standard error a failure reports.
const STDERR_TAIL: usize = 2048;

/// The input of an elaboration: the canonical bytes of the request bundle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlangInput {
    /// The canonical bytes of the request bundle.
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
pub struct SlangExchange {
    /// The file sandbox that the worker may use.
    pub sandbox: Sandbox,
}

impl craft_worker::Exchange for SlangExchange {
    type Input = SlangInput;
    type Output = Elaborated;

    #[allow(clippy::unnecessary_literal_bound)]
    fn worker(&self) -> &str {
        WORKER
    }

    /// slang has no conflict budget; its limits are in the bundle, so `budgets` is ignored.
    fn request(&self, input: &SlangInput, _budgets: Budgets) -> Result<Request, Diagnostic> {
        let mut req = worker_request(&input.bundle, MAX_EXCHANGE_BYTES);
        sandbox::add(&mut req, self.sandbox);
        Ok(req)
    }

    fn response(
        &self,
        _input: &SlangInput,
        resp: Response,
    ) -> Result<Outcome<Elaborated>, Diagnostic> {
        if resp.exit == EXIT_NO_SANDBOX {
            return Err(failed(
                NO_SANDBOX,
                resp.exit,
                &resp.stderr,
                "slang worker cannot deny itself file access",
            ));
        }
        if resp.exit != 0 {
            return Err(failed(
                SLANG_FAILED,
                resp.exit,
                &resp.stderr,
                "slang worker failed",
            ));
        }
        let note = sandbox::note("slang", self.sandbox, &resp)?;
        if let Some(size) = resp.too_large.get(EXCHANGE_FILE) {
            return Err(too_large(*size, MAX_EXCHANGE_BYTES));
        }
        // The runner gives every declared output, or fails with `WRK0104` when the worker
        // wrote none, so an absent file is read as empty (`RTL0101`).
        let bytes = resp.files.get(EXCHANGE_FILE).map_or(&[][..], Vec::as_slice);
        let exchange = read(bytes)?;
        let diags = note
            .into_iter()
            .chain(exchange.diags.iter().map(|d| {
                let code = match d.severity {
                    DiagSeverity::Error => error_code(&d.name),
                    DiagSeverity::Warning => warning_code(&d.name),
                    DiagSeverity::Note => note_code(&d.name),
                };
                let mut diag =
                    Diagnostic::new(code, d.msg.clone()).with_payload(json!({"slang": d.name}));
                if let Some(s) = &d.span {
                    // `read` checked the file index.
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

/// The answer of the worker in its `--ast-json` mode.
#[derive(Clone, Debug, PartialEq)]
pub struct AstJson {
    /// The bytes that slang's own AST serializer wrote.
    pub json: Vec<u8>,
    /// The note of the sandbox (`RTL0436`) when the worker ran under seccomp, else empty.
    pub diags: Vec<Diagnostic>,
}

/// The kind of job that runs the slang worker in its `--ast-json` mode: the same bundle bytes
/// as [`SlangExchange`], the output is slang's AST JSON and none of our exchange code runs.
#[derive(Clone, Copy, Debug, Default)]
pub struct SlangAstJson {
    /// The file sandbox that the worker may use.
    pub sandbox: Sandbox,
}

impl craft_worker::Exchange for SlangAstJson {
    type Input = SlangInput;
    type Output = AstJson;

    #[allow(clippy::unnecessary_literal_bound)]
    fn worker(&self) -> &str {
        WORKER
    }

    /// The bundle goes to the job directory unchanged; slang has no conflict budget.
    fn request(&self, input: &SlangInput, _budgets: Budgets) -> Result<Request, Diagnostic> {
        let mut req = ast_json_request(&input.bundle);
        sandbox::add(&mut req, self.sandbox);
        Ok(req)
    }

    fn response(
        &self,
        _input: &SlangInput,
        resp: Response,
    ) -> Result<Outcome<AstJson>, Diagnostic> {
        if resp.exit == EXIT_NO_SANDBOX {
            return Err(failed(
                NO_SANDBOX,
                resp.exit,
                &resp.stderr,
                "slang worker cannot deny itself file access",
            ));
        }
        if resp.exit != 0 {
            return Err(failed(
                SLANG_FAILED,
                resp.exit,
                &resp.stderr,
                "slang worker failed",
            ));
        }
        let diags = sandbox::note("slang", self.sandbox, &resp)?
            .into_iter()
            .collect();
        if let Some(size) = resp.too_large.get(AST_JSON_FILE) {
            return Err(too_large(*size, MAX_AST_JSON_BYTES));
        }
        let json = resp.files.get(AST_JSON_FILE).cloned().unwrap_or_default();
        Ok(Outcome::Done(AstJson { json, diags }))
    }
}

/// Runs the worker in its `--ast-json` mode on the exact bytes `bundle`.
///
/// # Errors
///
/// The diagnostic of the runner, `RTL0437` when the worker cannot deny itself file access, or
/// the failure code of the worker for any other non-zero exit.
pub fn ast_json(env: &WorkerEnv<'_>, bundle: &[u8]) -> Result<AstJson, Diagnostic> {
    let input = SlangInput {
        bundle: bundle.to_vec(),
    };
    match craft_worker::run(
        env,
        &SlangAstJson::default(),
        &input,
        Budgets { conflicts: 0 },
        "ast-json",
    )? {
        Outcome::Done(done) => Ok(done),
        // `SlangAstJson::response` never builds `Exhausted`.
        #[allow(
            clippy::unreachable,
            reason = "SlangAstJson::response never builds Exhausted"
        )]
        Outcome::Exhausted(_) => unreachable!("the slang ast-json mode has no budget"),
    }
}

/// The exit code of a worker that cannot deny itself file access.
const EXIT_NO_SANDBOX: i32 = 4;

/// The code of an error diagnostic of the exchange: the cut of the slang list, a check of the
/// worker, or slang's own error.
fn error_code(name: &str) -> craft_api::diag::Code {
    match name {
        "ErrorLimitReached" | "ElaborationStopped" => SLANG_CUT,
        "IncludeOutsideBundle" => INCLUDE_OUTSIDE,
        "IncludeChainTooDeep" => INCLUDE_CHAIN,
        "WildcardToUndefinedModule" | "PositionalConnectionToUndefinedModule" => CELL_NO_PINS,
        "ParameterOnLibraryCell" => CELL_PARAMS,
        "UnsupportedByWorker" => WORKER_CANNOT,
        "InvalidWithoutError" => INVALID_NO_ERROR,
        "HierarchicalReference" => HIER_REF,
        "InterfacePortNoModport" => IFACE_NO_MODPORT,
        "GenericInterfacePort" => IFACE_GENERIC,
        "InterfacePortAlias" => IFACE_ALIAS,
        "InterfaceOfInterface" => IFACE_OF_IFACE,
        "InterfaceInInterface" => IFACE_IN_IFACE,
        _ => SLANG_ERROR,
    }
}

/// The code of a warning of the exchange: the warning of the worker about an unknown condition,
/// or a warning of slang.
fn warning_code(name: &str) -> craft_api::diag::Code {
    match name {
        "UnknownCondition" => COND_UNKNOWN,
        "UnknownToTwoState" => UNKNOWN_TWO_STATE,
        "UnknownCaseSelector" => UNKNOWN_CASE,
        _ => SLANG_WARNING,
    }
}

/// The code of a note of the exchange: the notes of the worker about the options of the
/// request, or a note of slang.
fn note_code(name: &str) -> craft_api::diag::Code {
    match name {
        "CompatModeApplied" => COMPAT_APPLIED,
        "UseBeforeDeclareAllowed" => USE_BEFORE_DECLARE,
        "TranslateOffApplied" => TRANSLATE_OFF_APPLIED,
        "SynthesisDefineApplied" => SYNTHESIS_DEFINE_APPLIED,
        _ => SLANG_NOTE,
    }
}

/// The canonical bytes of the request bundle for `rtl`: the sources and headers, the include
/// directories, the defines, the unit mode, the tops `top`, the parameter overrides `params`
/// as (name, value text), the slang options `options` and the fixed limits [`SLANG_LIMITS`](craft_slang::SLANG_LIMITS).
#[must_use]
pub fn request(
    rtl: &Rtl,
    top: &[String],
    params: &[(String, String)],
    options: &SlangOptions,
) -> Vec<u8> {
    let files = rtl.files();
    let of_kind = |kind| -> Vec<(&str, &str)> {
        files
            .iter()
            .filter(|(k, _, _)| *k == kind)
            .map(|(_, path, text)| (*path, *text))
            .collect()
    };
    let sources = of_kind(FileKind::Source);
    let headers = of_kind(FileKind::Header);
    let include_dirs = rtl.include_dirs();
    let defines = rtl.defines();
    craft_slang::request(&RequestInput {
        sources: &sources,
        headers: &headers,
        include_dirs: &include_dirs,
        defines: &defines,
        unit: rtl.unit(),
        top,
        params,
        options,
    })
}

/// Elaborates `rtl` with the slang worker.
///
/// The request is [`request`] for `rtl`, `top`, `params` and `options`. The job runs under the
/// task name `elaborate`.
///
/// # Errors
///
/// Every diagnostic of the job when one is an error: the codes of the runner, `RTL0110` and
/// the `RTL01xx` codes of the exchange as one diagnostic, `RTL0437` when the worker cannot
/// deny itself file access, or the diagnostics of the exchange (`RTL0401` to `RTL0408`,
/// `RTL0410` and `RTL0447`) when it holds an error. A run under seccomp adds the note `RTL0436` first.
pub fn elaborate(
    env: &WorkerEnv<'_>,
    rtl: &Rtl,
    top: &[String],
    params: &[(String, String)],
    options: &SlangOptions,
) -> Result<Elaborated, Vec<Diagnostic>> {
    elaborate_bundle(env, request(rtl, top, params, options))
}

/// [`elaborate`] on the request `bytes` (as [`request`] makes them), so a caller that keeps the
/// request keeps exactly what the worker got.
///
/// # Errors
///
/// As [`elaborate`].
pub fn elaborate_bundle(
    env: &WorkerEnv<'_>,
    bytes: Vec<u8>,
) -> Result<Elaborated, Vec<Diagnostic>> {
    elaborate_bundle_in(env, bytes, Sandbox::Auto)
}

/// [`elaborate_bundle`] with the file sandbox `sandbox`: the tests of the seccomp path ask for
/// [`Sandbox::Seccomp`].
///
/// # Errors
///
/// As [`elaborate`].
pub fn elaborate_bundle_in(
    env: &WorkerEnv<'_>,
    bytes: Vec<u8>,
    sandbox: Sandbox,
) -> Result<Elaborated, Vec<Diagnostic>> {
    let input = SlangInput { bundle: bytes };
    let budgets = Budgets { conflicts: 0 };
    match craft_worker::run(
        env,
        &SlangExchange { sandbox },
        &input,
        budgets,
        "elaborate",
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
        // `SlangExchange::response` never builds `Exhausted`, and `craft_worker` passes the
        // response through.
        #[allow(
            clippy::unreachable,
            reason = "SlangExchange::response never builds Exhausted"
        )]
        Ok(Outcome::Exhausted(_)) => unreachable!("the slang exchange has no budget"),
    }
}

fn failed(code: craft_api::diag::Code, exit: i32, stderr: &[u8], what: &str) -> Diagnostic {
    let start = stderr.len().saturating_sub(STDERR_TAIL);
    let tail = String::from_utf8_lossy(&stderr[start..]);
    let tail = tail.trim();
    Diagnostic::new(code, format!("{what} (exit code {exit}): {tail}"))
        .with_payload(json!({"exit": exit, "stderr": tail}))
}
