// Parses the GHDL request bundle (`sc-ghdl-request` version 1).
#pragma once

#include <cstdint>
#include <string>
#include <string_view>
#include <utility>
#include <vector>

namespace sc {

struct VhdlSource {
    std::string library;
    std::string path;
    std::string text;
};

struct GhdlLimits {
    uint32_t maxHierarchyDepth = 128;
    uint32_t maxGenerateSteps = 131072;
    uint32_t errorLimit = 64;
};

struct GhdlOptions {
    std::string std = "vhdl-2008";
    bool relaxed = false;
};

struct GhdlRequest {
    std::vector<VhdlSource> sources;
    std::vector<std::string> top;
    std::vector<std::pair<std::string, std::string>> generics;
    GhdlLimits limits;
    GhdlOptions options;
};

// Parses `text` as a GHDL request bundle. Throws std::runtime_error on invalid input.
GhdlRequest parseGhdlRequest(std::string_view text);

} // namespace sc
