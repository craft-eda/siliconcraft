//! The request of the slang worker: the bundle of sources, options and limits, and the call
//! that hands it to the worker.
//!
//! This crate is the one home of the settings that decide what slang reads. It knows no
//! exchange, no lowering and no design database: the frontend (`sc-frontend`) re-exports it
//! and reads the answer, and the equivalence checker (`sc-equiv-rtl`) builds its own requests
//! from it.
//!
//! - [`mod@bundle`]: the types of the request ([`SlangOptions`], [`Compat`], [`CompilationUnit`],
//!   [`SlangLimits`], [`SLANG_LIMITS`]) and its canonical bytes ([`bundle()`]).
//! - [`knobs`]: the knobs `frontend.compat`, `frontend.allow_use_before_declare`,
//!   `frontend.translate_off` and `frontend.synthesis_define`, and [`SlangOptions::from_knobs`].
//!   There is no knob for the time scale: [`SLANG_SETTINGS`] fixes a default one.
//! - [`request`]: the bundle for plain source lists, with the fixed limits.
//! - [`worker_request`]: the job that the pinned worker `slang` runs for a bundle.

pub mod bundle;
pub mod knobs;

pub use knobs::SlangKnobs;
use sc_worker::Request;

pub use bundle::{
    BundleInput, Compat, CompilationUnit, REQUEST_FORMAT, REQUEST_VERSION, SLANG_LIMITS,
    SLANG_SETTINGS, SlangLimits, SlangOptions, SlangSettings, TRANSLATE_OFF_FORMATS, bundle,
};

/// The name of the slang worker (`SC_WORKERS`).
pub const WORKER: &str = "slang";
/// The name of the request file in the job directory.
pub const BUNDLE_FILE: &str = "bundle.json";
/// The name of the file the worker writes.
pub const EXCHANGE_FILE: &str = "exchange.json";
/// The name of the file the worker writes in its `--ast-json` mode.
pub const AST_JSON_FILE: &str = "ast.json";
/// The most bytes of slang's AST JSON that the runner reads: 1 GiB.
pub const MAX_AST_JSON_BYTES: u64 = 1 << 30;

/// The sources and settings of one request. The limits are always [`SLANG_LIMITS`].
#[derive(Clone, Copy, Debug)]
pub struct RequestInput<'a> {
    /// The source files as (logical path, text), in compilation order.
    pub sources: &'a [(&'a str, &'a str)],
    /// The files that `` `include `` can reach, as (logical path, text).
    pub headers: &'a [(&'a str, &'a str)],
    /// The logical directories searched for includes, in order.
    pub include_dirs: &'a [&'a str],
    /// The macro definitions as (name, value).
    pub defines: &'a [(&'a str, Option<&'a str>)],
    /// How the files form compilation units.
    pub unit: CompilationUnit,
    /// The top module names; empty lets slang choose.
    pub top: &'a [String],
    /// The parameter overrides of the top modules as (name, value text).
    pub params: &'a [(String, String)],
    /// The slang options that change what is read.
    pub options: &'a SlangOptions,
}

/// The canonical bytes of the request bundle for `input`, with the fixed limits
/// [`SLANG_LIMITS`].
#[must_use]
pub fn request(input: &RequestInput<'_>) -> Vec<u8> {
    bundle(&BundleInput {
        sources: input.sources,
        headers: input.headers,
        include_dirs: input.include_dirs,
        defines: input.defines,
        unit: input.unit,
        top: input.top,
        params: input.params,
        limits: &SLANG_LIMITS,
        options: input.options,
    })
}

/// The job of the slang worker for the bundle `bundle`: it reads [`BUNDLE_FILE`] and writes
/// [`EXCHANGE_FILE`], of which the runner reads at most `max_output_bytes`.
#[must_use]
pub fn worker_request(bundle: &[u8], max_output_bytes: u64) -> Request {
    Request {
        args: ["--request", BUNDLE_FILE, "--out", EXCHANGE_FILE]
            .map(String::from)
            .to_vec(),
        stdin: Vec::new(),
        files: vec![(BUNDLE_FILE.to_owned(), bundle.to_vec())],
        outputs: vec![EXCHANGE_FILE.to_owned()],
        optional_outputs: Vec::new(),
        max_output_bytes,
    }
}

/// The job of the slang worker in its `--ast-json` mode for the bundle `bundle`: the same
/// worker and the same bundle bytes as [`worker_request`], and the output is slang's own AST
/// JSON ([`AST_JSON_FILE`], at most [`MAX_AST_JSON_BYTES`]).
#[must_use]
pub fn ast_json_request(bundle: &[u8]) -> Request {
    Request {
        args: ["--request", BUNDLE_FILE, "--ast-json", AST_JSON_FILE]
            .map(String::from)
            .to_vec(),
        stdin: Vec::new(),
        files: vec![(BUNDLE_FILE.to_owned(), bundle.to_vec())],
        outputs: vec![AST_JSON_FILE.to_owned()],
        optional_outputs: Vec::new(),
        max_output_bytes: MAX_AST_JSON_BYTES,
    }
}
