// The emitter: the elaborated slang design as a slang exchange, version 1.
#pragma once

#include <cstdint>
#include <iosfwd>
#include <memory>
#include <string>
#include <string_view>
#include <unordered_map>
#include <vector>

#include "request.h"
#include "slang/ast/Compilation.h"
#include "slang/text/SourceManager.h"

namespace sc {

// The files of the request in the order of the exchange `files` table (sorted by logical
// path), and the slang buffer of each.
struct FileTable {
    std::vector<std::string> paths;
    std::unordered_map<uint32_t, uint32_t> byBuffer;
};

// An error diagnostic that the worker raised before the emitter ran.
struct WorkerDiag {
    std::string name;
    std::string msg;
    bool hasSpan = false;
    uint32_t file = 0, start = 0, end = 0;
};

// Writes the exchange for the compilation `compilation`. `errorLimit` is the limit that the
// compilation was given; `extra` are the diagnostics of the worker. A slang diagnostic
// `CouldNotOpenIncludeFile` at a location of `suppressed` is left out.
std::string emitExchange(slang::ast::Compilation& compilation, slang::SourceManager& sm,
                         const FileTable& files, std::string_view version, uint32_t errorLimit,
                         const std::vector<WorkerDiag>& extra,
                         const std::vector<slang::SourceLocation>& suppressed);

// Prints `<enum>\t<kind>` for every kind of slang that the worker classifies, sorted.
void listKinds(std::ostream& out);

} // namespace sc
