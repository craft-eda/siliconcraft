// The request bundle that the worker reads (`exchange::bundle` of sc-frontend writes it).
#pragma once

#include <cstdint>
#include <optional>
#include <stdexcept>
#include <string>
#include <string_view>
#include <vector>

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

struct Request {
    bool perFile = false;
    std::vector<SourceText> sources;
    std::vector<SourceText> headers;
    std::vector<std::string> includeDirs;
    std::vector<Define> defines;
    std::vector<std::string> top;
    std::vector<Param> params;
    Limits limits;
};

struct RequestError : std::runtime_error {
    using std::runtime_error::runtime_error;
};

// Parses and checks a request. Throws RequestError with a message for the user.
Request parseRequest(std::string_view bytes);

} // namespace sc
