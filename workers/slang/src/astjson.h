// The `--ast-json` mode: slang's own AST JSON of an elaborated design.
//
// This unit uses slang's `ASTSerializer` and nothing of the exchange (no `emit.h`, no `json.h`,
// no symbol of namespace `sc` is referenced: the build checks the undefined symbols of its
// object file), so the output is what slang writes, with its object addresses renumbered.
#pragma once

#include <cstddef>
#include <iosfwd>
#include <string>
#include <vector>

#include "slang/ast/Compilation.h"
#include "slang/text/SourceManager.h"

namespace sc {

// Writes to `out` what `slang --ast-json - --ast-json-source-info --ast-json-detailed-types`
// writes for `compilation`: the design, then the definitions. The serializer writes the address
// of every object it serializes (`addr`) and of the symbols and types it links (a string
// `<address> <name>`); the addresses differ from run to run, so each one is replaced by its
// number in the order of first appearance in the output (1, 2, ...). Only the members that the
// serializer writes addresses in are read (`kLinkMembers` in astjson.cpp), as tokens of the JSON
// text: every other number and string, a constant or a name of the design, passes through
// unchanged. A type is written once: a later use of it is cut to its `name`, `kind`, source position and `addr`, a range that stays in its file loses `source_file_end`, and the indentation is left out (see `SlimBuf` in astjson.cpp). Two facts the serializer does not write are added: `isSigned` on integral type nodes, and `conversionKind` on conversions (a second serialization; `ConvBuf`). The definitions of equal names are ordered by source location. It elaborates the
// whole design first, as the driver does, and streams the text to `out` as the serializer
// flushes it. The result is false, with the reason in `problem`, when a type name with parameters
// (`C#(...)`) was written (it may hold an address that is not renumbered) or a conversion was
// written without its kind.
bool writeAstJson(slang::ast::Compilation& compilation, std::ostream& out, std::string& problem);

// Writes the slang diagnostics that are errors to `err`, one line each, and returns their
// number. The severities are those of the exchange mode: slang's table, or the one of
// `--compat=vcs` with `compatVcs`, and a name declared twice is an error in every mode. A
// `CouldNotOpenIncludeFile` at a location of `suppressed` is left out (the worker has its own
// error for it). A design that slang stopped visiting adds one line and counts as one error.
size_t reportAstErrors(slang::ast::Compilation& compilation, slang::SourceManager& sm,
                       bool compatVcs, const std::vector<slang::SourceLocation>& suppressed,
                       std::ostream& err);

} // namespace sc
