//! The request bundle: the sources, libraries, generics, options and limits that the GHDL
//! worker reads.
//!
//! The bundle is canonical JSON like the exchange: no whitespace, members in the order of
//! the structs below, and tables in the order the caller gives them.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The `format` member of every GHDL request.
pub const REQUEST_FORMAT: &str = "sc-ghdl-request";
/// The `version` member of every GHDL request.
pub const REQUEST_VERSION: u32 = 1;

/// The VHDL standard edition (`--std`).
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VhdlStd {
    /// IEEE Std 1076-1993 (`--std=93`).
    #[serde(rename = "vhdl-1993")]
    Vhdl1993,
    /// IEEE Std 1076-2008 (`--std=08`).
    #[default]
    #[serde(rename = "vhdl-2008")]
    Vhdl2008,
    /// IEEE Std 1076-2019 (`--std=19`).
    #[serde(rename = "vhdl-2019")]
    Vhdl2019,
}

impl VhdlStd {
    /// The `--std` flag value that GHDL takes.
    #[must_use]
    pub const fn ghdl_flag(self) -> &'static str {
        match self {
            Self::Vhdl1993 => "93",
            Self::Vhdl2008 => "08",
            Self::Vhdl2019 => "19",
        }
    }
}

/// The elaboration limits of the GHDL worker. Fixed values, part of every request.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct GhdlLimits {
    /// The deepest instance hierarchy allowed.
    pub max_hierarchy_depth: u32,
    /// The most generate iterations allowed per module.
    pub max_generate_steps: u32,
    /// The most errors reported before stopping.
    pub error_limit: u32,
}

/// Fixed limits of every GHDL request, matching the hierarchy and error bounds of the slang
/// request (`SLANG_LIMITS`).
pub const GHDL_LIMITS: GhdlLimits = GhdlLimits {
    max_hierarchy_depth: 128,
    max_generate_steps: 131_072,
    error_limit: 64,
};

/// The GHDL options that change what is read.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct GhdlOptions {
    /// The VHDL language standard.
    pub std: VhdlStd,
    /// Relax some VHDL semantic rules (`-frelaxed` of GHDL). Off by default; raises a note
    /// when on.
    pub relaxed: bool,
}

/// One VHDL source file in analysis order.
#[derive(Clone, Copy, Debug)]
pub struct VhdlSource<'a> {
    /// The logical VHDL library name (for example `work` or `neorv32`).
    pub library: &'a str,
    /// The logical path in the request bundle.
    pub path: &'a str,
    /// The UTF-8 source text.
    pub text: &'a str,
}

/// The inputs of [`bundle`].
#[derive(Clone, Copy, Debug)]
pub struct BundleInput<'a> {
    /// The VHDL source files, in analysis order.
    pub sources: &'a [VhdlSource<'a>],
    /// The top entity names (at least one).
    pub top: &'a [String],
    /// Top-level generic overrides as (name, value text).
    pub generics: &'a [(String, String)],
    /// The fixed elaboration limits.
    pub limits: &'a GhdlLimits,
    /// The GHDL options that change what is read.
    pub options: &'a GhdlOptions,
}

#[derive(Serialize)]
struct RequestWire<'a> {
    format: &'static str,
    version: u32,
    sources: Vec<SourceWire<'a>>,
    top: &'a [String],
    generics: Vec<GenericWire<'a>>,
    limits: &'a GhdlLimits,
    options: &'a GhdlOptions,
}

#[derive(Serialize)]
struct SourceWire<'a> {
    library: &'a str,
    path: &'a str,
    text: &'a str,
}

#[derive(Serialize)]
struct GenericWire<'a> {
    name: &'a str,
    value: &'a str,
}

/// The canonical JSON bytes of a request bundle for `input`.
#[must_use]
#[allow(
    clippy::missing_panics_doc,
    reason = "serialising a struct of strings, booleans and integers to JSON never fails"
)]
pub fn bundle(input: &BundleInput<'_>) -> Vec<u8> {
    let wire = RequestWire {
        format: REQUEST_FORMAT,
        version: REQUEST_VERSION,
        sources: input
            .sources
            .iter()
            .map(|s| SourceWire {
                library: s.library,
                path: s.path,
                text: s.text,
            })
            .collect(),
        top: input.top,
        generics: input
            .generics
            .iter()
            .map(|(name, value)| GenericWire { name, value })
            .collect(),
        limits: input.limits,
        options: input.options,
    };
    #[allow(
        clippy::expect_used,
        reason = "RequestWire has only strings, numbers, bools and structs"
    )]
    serde_json::to_vec(&wire).expect("serialising a GHDL request bundle cannot fail")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundle_writes_canonical_json_in_field_order() {
        let sources = [VhdlSource {
            library: "neorv32",
            path: "rtl/top.vhd",
            text: "entity top is end entity;",
        }];
        let top = vec!["top".to_owned()];
        let generics = vec![("WIDTH".to_owned(), "8".to_owned())];
        let options = GhdlOptions::default();
        let bytes = bundle(&BundleInput {
            sources: &sources,
            top: &top,
            generics: &generics,
            limits: &GHDL_LIMITS,
            options: &options,
        });
        let text = std::str::from_utf8(&bytes).unwrap_or("");
        assert_eq!(
            text,
            r#"{"format":"sc-ghdl-request","version":1,"sources":[{"library":"neorv32","path":"rtl/top.vhd","text":"entity top is end entity;"}],"top":["top"],"generics":[{"name":"WIDTH","value":"8"}],"limits":{"max_hierarchy_depth":128,"max_generate_steps":131072,"error_limit":64},"options":{"std":"vhdl-2008","relaxed":false}}"#
        );
    }
}
