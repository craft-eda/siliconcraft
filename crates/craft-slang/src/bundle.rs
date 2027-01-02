//! The request bundle: the sources, options and limits that the slang worker reads.
//!
//! The bundle is canonical JSON like the exchange: no whitespace, members in the order of
//! the structs below, and tables in the order the caller gives them.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The `format` member of every request.
pub const REQUEST_FORMAT: &str = "sc-slang-request";
/// The `version` member of every request.
pub const REQUEST_VERSION: u32 = 2;

/// How the sources form compilation units.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CompilationUnit {
    /// All files are one compilation unit.
    Single,
    /// Each file is its own compilation unit.
    PerFile,
}

/// The elaboration limits of slang. They change what elaborates or what the exchange
/// holds, so they are fixed values and part of every request.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SlangLimits {
    /// The deepest instance hierarchy (`maxInstanceDepth`).
    pub max_hierarchy_depth: u32,
    /// The deepest nesting of checker instances (`maxCheckerInstanceDepth`).
    pub max_checker_instance_depth: u32,
    /// The most steps of generate loop and conditional expansion (`maxGenerateSteps`).
    pub max_generate_steps: u32,
    /// The deepest constant function call stack (`maxConstexprDepth`).
    pub max_constexpr_depth: u32,
    /// The most steps of constant function evaluation (`maxConstexprSteps`).
    pub max_constexpr_steps: u32,
    /// The most bits one constant value can occupy in constant evaluation
    /// (`maxConstantSize`).
    pub max_constant_size: u64,
    /// The most iterations of defparam resolution (`maxDefParamSteps`).
    pub max_defparam_steps: u32,
    /// The most blocks allowed in defparam resolution (`maxDefParamBlocks`).
    pub max_defparam_blocks: u32,
    /// The largest instance array (`maxInstanceArray`).
    pub max_instance_array: u32,
    /// The most members of one enum declaration (`maxEnumValues`).
    pub max_enum_values: u32,
    /// The deepest recursive generic class specialization
    /// (`maxRecursiveClassSpecialization`).
    pub max_recursive_class_specialization: u32,
    /// The most errors before slang stops walking the tree (`errorLimit`).
    pub error_limit: u32,
}

/// The limits of every request: the defaults of `CompilationOptions` in slang 12.1, read from
/// `include/slang/ast/Compilation.h` (slang v12.1, lines 163 to 213). The worker is built
/// from the same release; its pin must give the same values.
pub const SLANG_LIMITS: SlangLimits = SlangLimits {
    max_hierarchy_depth: 128,
    max_checker_instance_depth: 64,
    max_generate_steps: 131_072,
    max_constexpr_depth: 128,
    max_constexpr_steps: 1_000_000,
    max_constant_size: 8 * 1024 * 1024,
    max_defparam_steps: 128,
    max_defparam_blocks: u32::MAX,
    max_instance_array: 65_535,
    max_enum_values: 65_535,
    max_recursive_class_specialization: 8,
    error_limit: 64,
};

/// The slang settings that every request carries and no knob changes. The synthesis frontend and
/// the equivalence check run the worker on the same bundle, so they read the design with the same
/// settings; the worker has none of its own. Each member is written with its slang driver flag
/// in `design/equivalence-check/slang-settings.md`.
#[derive(Serialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlangSettings {
    /// The language version (`--std`).
    pub language_version: &'static str,
    /// An instance of a module that is not defined is a library cell, not an error
    /// (`--ignore-unknown-modules`).
    pub ignore_unknown_modules: bool,
    /// The comment formats of the option `translate_off`, each as `<common>,<start>,<end>`
    /// (`--translate-off-format`).
    pub translate_off_formats: &'static [&'static str],
    /// The predefine of the option `synthesis_define`, as `NAME=VALUE` (`-D`).
    pub synthesis_macro: &'static str,
    /// The time scale of a design element that has none (`--timescale`). Time has no meaning for
    /// synthesis; the value only meets the rule of IEEE 1800-2023 that, once one design element
    /// has a time scale, all have one. It is not an option and not a knob.
    pub default_timescale: &'static str,
    /// Run the post-elaboration analysis (`--disable-analysis` when false). The worker has
    /// none, so only false is valid.
    pub analysis: bool,
}

/// The settings of every request: the six formats that `read_slang` of Yosys gives by default,
/// the language of the frontend, `SYNTHESIS=1` and no analysis.
pub const SLANG_SETTINGS: SlangSettings = SlangSettings {
    language_version: "1800-2023",
    ignore_unknown_modules: true,
    translate_off_formats: &TRANSLATE_OFF_FORMATS,
    synthesis_macro: "SYNTHESIS=1",
    default_timescale: "1ns/1ns",
    analysis: false,
};

/// The comment formats of `translate_off`: a common word, then the words that start and end a
/// skipped region.
pub const TRANSLATE_OFF_FORMATS: [&str; 6] = [
    "pragma,synthesis_off,synthesis_on",
    "pragma,translate_off,translate_on",
    "synopsys,synthesis_off,synthesis_on",
    "synopsys,translate_off,translate_on",
    "synthesis,translate_off,translate_on",
    "xilinx,translate_off,translate_on",
];

/// The compatibility mode of slang (`--compat`). `all` is not offered: it adds options for
/// interface ports at the top and for unnamed generate blocks that the lowering has no form
/// for.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Compat {
    /// The language as IEEE 1800-2023 defines it.
    #[default]
    Default,
    /// What slang's `--compat=vcs` sets: twelve compilation flags and the severities of some
    /// diagnostics, listed in the note `RTL0411`.
    Vcs,
}

impl Compat {
    /// The name as the `frontend.compat` knob spells it.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Compat::Default => "default",
            Compat::Vcs => "vcs",
        }
    }
}

/// The slang options that change what is read. The worker writes a note for each one that is
/// on, so a design read with them says so. `translate_off` and `synthesis_define` are on by
/// default, as in a synthesis read (`read_slang` of Yosys); the others are off.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SlangOptions {
    /// The compatibility mode (`--compat`).
    pub compat: Compat,
    /// `--allow-use-before-declare`.
    pub allow_use_before_declare: bool,
    /// Skip the text between the comment directives `translate_off` and `translate_on`
    /// (`--translate-off-format` of slang, the six formats that `read_slang` gives by default).
    pub translate_off: bool,
    /// Define the macro `SYNTHESIS` as `1` (`read_slang` does, unless told not to).
    pub synthesis_define: bool,
}

impl Default for SlangOptions {
    fn default() -> SlangOptions {
        SlangOptions {
            compat: Compat::Default,
            allow_use_before_declare: false,
            translate_off: true,
            synthesis_define: true,
        }
    }
}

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
    /// The slang options that change what is read.
    pub options: &'a SlangOptions,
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
    options: &'a SlangOptions,
    settings: &'a SlangSettings,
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
        options: input.options,
        settings: &SLANG_SETTINGS,
    };
    // Plain structs with string keys cannot fail to serialise.
    serde_json::to_vec(&out).unwrap_or_default()
}
