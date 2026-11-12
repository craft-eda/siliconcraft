// The request bundle that the worker reads (`exchange::bundle` of sc-frontend writes it).
#pragma once

#include <cstdint>
#include <optional>
#include <stdexcept>
#include <string>
#include <string_view>
#include <vector>

#include "slang/util/LanguageVersion.h"

namespace sc {

struct SourceText {
    std::string path;
    std::string text;
};

struct Define {
    std::string name;
    std::optional<std::string> value;
};

struct Param {
    std::string name;
    std::string value;
};

// The slang limits of the request, in the order of `SlangLimits` in sc-frontend.
struct Limits {
    uint32_t maxHierarchyDepth = 0;
    uint32_t maxCheckerInstanceDepth = 0;
    uint32_t maxGenerateSteps = 0;
    uint32_t maxConstexprDepth = 0;
    uint32_t maxConstexprSteps = 0;
    uint64_t maxConstantSize = 0;
    uint32_t maxDefparamSteps = 0;
    uint32_t maxDefparamBlocks = 0;
    uint32_t maxInstanceArray = 0;
    uint32_t maxEnumValues = 0;
    uint32_t maxRecursiveClassSpecialization = 0;
    uint32_t errorLimit = 0;
};

// The slang options of the request. Each one changes what is read, so the worker says so with
// a note for each one that is on (`CompatModeApplied` and the like).
struct Options {
    // `--compat=vcs` of the slang driver: its compilation flags, diagnostic severities, the
    // trailing space of a macro continuation and the include search order.
    bool compatVcs = false;
    // `--allow-use-before-declare`.
    bool allowUseBeforeDeclare = false;
    // The comment directives `translate_off` and `translate_on` (and the other spellings of
    // `read_slang`) mark text that is skipped.
    bool translateOff = true;
    // The macro `SYNTHESIS` is defined as `1`.
    bool synthesisDefine = true;
};

// A comment format of `translate_off`: a common word, then the words that start and end a
// skipped region, as `--translate-off-format` of slang takes them.
struct TranslateOffFormat {
    std::string common;
    std::string start;
    std::string end;
};

// The settings that every request carries and no knob changes (`settings` of the bundle,
// `SlangSettings` in sc-frontend). The worker has no setting of its own.
struct Settings {
    // The version named as `--std` of slang spells it.
    slang::LanguageVersion languageVersion = slang::LanguageVersion::Default;
    // An instance of an undefined module is a library cell, not an error.
    bool ignoreUnknownModules = false;
    std::vector<TranslateOffFormat> translateOffFormats;
    // The predefine of `synthesis_define`, `NAME=VALUE`, and its name.
    std::string synthesisMacro;
    // `--timescale`: the time scale of a design element that has none, as `1ns/1ns`. Time has
    // no meaning for synthesis; this only meets the rule that all design elements have a time
    // scale once one has.
    std::string defaultTimescale;
    std::string synthesisName;
};

struct Request {
    bool perFile = false;
    std::vector<SourceText> sources;
    std::vector<SourceText> headers;
    std::vector<std::string> includeDirs;
    std::vector<Define> defines;
    std::vector<std::string> top;
    std::vector<Param> params;
    Limits limits;
    Options options;
    Settings settings;
};

struct RequestError : std::runtime_error {
    using std::runtime_error::runtime_error;
};

// Parses and checks a request. Throws RequestError with a message for the user.
Request parseRequest(std::string_view bytes);

} // namespace sc
