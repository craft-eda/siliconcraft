//! The request of the GHDL worker: the bundle of VHDL sources, libraries, generics, options
//! and limits, and the call that hands it to the worker.
//!
//! Mirrors `sc-slang`: owns the settings that decide what GHDL reads and knows no exchange,
//! no lowering and no design database.

pub mod bundle;
pub mod knobs;

pub use bundle::{
    BundleInput, GHDL_LIMITS, GhdlLimits, GhdlOptions, REQUEST_FORMAT, REQUEST_VERSION, VhdlSource,
    VhdlStd, bundle,
};
pub use knobs::GhdlKnobs;
use sc_worker::Request;

/// The name of the GHDL worker (`SC_WORKERS`).
pub const WORKER: &str = "ghdl";
/// The name of the request file in the job directory.
pub const BUNDLE_FILE: &str = "bundle.json";
/// The name of the file the worker writes.
pub const EXCHANGE_FILE: &str = "exchange.json";

/// The sources and settings of one GHDL request. The limits are always [`GHDL_LIMITS`].
#[derive(Clone, Copy, Debug)]
pub struct RequestInput<'a> {
    /// The VHDL source files as (library, logical path, text), in analysis order.
    pub sources: &'a [VhdlSource<'a>],
    /// The top entity names.
    pub top: &'a [String],
    /// The generic overrides of the top entity as (name, value text).
    pub generics: &'a [(String, String)],
    /// The GHDL options that change what is read.
    pub options: &'a GhdlOptions,
}

/// The canonical bytes of the request bundle for `input`, with the fixed limits [`GHDL_LIMITS`].
#[must_use]
pub fn request(input: &RequestInput<'_>) -> Vec<u8> {
    bundle(&BundleInput {
        sources: input.sources,
        top: input.top,
        generics: input.generics,
        limits: &GHDL_LIMITS,
        options: input.options,
    })
}

/// The job of the GHDL worker for the bundle `bundle`: it reads [`BUNDLE_FILE`] and writes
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
