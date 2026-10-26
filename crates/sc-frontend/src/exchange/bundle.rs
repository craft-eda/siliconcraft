//! The request bundle: the sources, options and limits that the slang worker reads.
//!
//! The bundle is canonical JSON like the exchange: no whitespace, members in the order of
//! the structs below, and tables in the order the caller gives them.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The `format` member of every request.
pub const REQUEST_FORMAT: &str = "sc-slang-request";
/// The `version` member of every request.
pub const REQUEST_VERSION: u32 = 1;

/// How the sources form compilation units.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CompilationUnit {
    /// All files are one compilation unit.
    Single,
    /// Each file is its own compilation unit.
    PerFile,
}

/// The elaboration limits of slang. They change what elaborates, so they are fixed values
/// and part of every request.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SlangLimits {
    /// The deepest instance hierarchy.
    pub max_hierarchy_depth: u32,
    /// The most steps of generate loop and conditional expansion.
    pub max_generate_steps: u32,
    /// The deepest constant function call stack.
    pub max_constexpr_depth: u32,
    /// The most steps of constant function evaluation.
    pub max_constexpr_steps: u32,
    /// The largest instance array.
    pub max_instance_array: u32,
}

/// The limits of every request: the defaults of slang's `CompilationOptions` in the release
/// the worker is built from.
pub const SLANG_LIMITS: SlangLimits = SlangLimits {
    max_hierarchy_depth: 128,
    max_generate_steps: 131_072,
    max_constexpr_depth: 128,
    max_constexpr_steps: 1_000_000,
    max_instance_array: 65_535,
};

/// What to elaborate and how.
#[derive(Clone, Copy, Debug)]
pub struct BundleInput<'a> {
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
    /// The elaboration limits.
    pub limits: &'a SlangLimits,
}

#[derive(Serialize)]
struct FileOut<'a> {
    path: &'a str,
    text: &'a str,
}

#[derive(Serialize)]
struct DefineOut<'a> {
    name: &'a str,
    value: Option<&'a str>,
}

#[derive(Serialize)]
struct ParamOut<'a> {
    name: &'a str,
    value: &'a str,
}

#[derive(Serialize)]
struct RequestOut<'a> {
    format: &'static str,
    version: u32,
    unit: CompilationUnit,
    sources: Vec<FileOut<'a>>,
    headers: Vec<FileOut<'a>>,
    include_dirs: &'a [&'a str],
    defines: Vec<DefineOut<'a>>,
    top: &'a [String],
    params: Vec<ParamOut<'a>>,
    limits: &'a SlangLimits,
}

fn files<'a>(v: &'a [(&'a str, &'a str)]) -> Vec<FileOut<'a>> {
    v.iter()
        .map(|(path, text)| FileOut { path, text })
        .collect()
}

/// The canonical bytes of the request for `input`.
#[must_use]
pub fn bundle(input: &BundleInput<'_>) -> Vec<u8> {
    let out = RequestOut {
        format: REQUEST_FORMAT,
        version: REQUEST_VERSION,
        unit: input.unit,
        sources: files(input.sources),
        headers: files(input.headers),
        include_dirs: input.include_dirs,
        defines: input
            .defines
            .iter()
            .map(|(name, value)| DefineOut {
                name,
                value: *value,
            })
            .collect(),
        top: input.top,
        params: input
            .params
            .iter()
            .map(|(name, value)| ParamOut { name, value })
            .collect(),
        limits: input.limits,
    };
    // Plain structs with string keys cannot fail to serialise.
    serde_json::to_vec(&out).unwrap_or_default()
}
