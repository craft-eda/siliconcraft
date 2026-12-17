// sc-slang-worker: elaborates a request bundle with slang and writes a slang exchange.
//
//   sc-slang-worker --request bundle.json --out exchange.json [--sandbox-report sandbox.txt]
//                   [--sandbox seccomp]
//   sc-slang-worker --request bundle.json --ast-json ast.json [--sandbox-report sandbox.txt]
//                   [--sandbox seccomp]
//   sc-slang-worker --list-kinds
//   sc-slang-worker --sandbox-probe [--sandbox seccomp]
//   sc-slang-worker --version
//
// Exit 0 when the exchange is written (also when slang reports errors), 2 with a message on
// standard error when the request is not valid, 1 on an internal error, 4 when the file
// system sandbox cannot be set up. `--sandbox-report` names a file that gets one line, the
// sandbox in force (`landlock`, `seccomp` or `macos`). `--sandbox seccomp` uses seccomp also
// where Landlock exists (the tests of the seccomp path).
// `--sandbox-probe` applies the sandbox, does no job and checks that the calls it must deny
// fail and the calls on an open descriptor work (`sandbox.h`); exit 0 when all do, 1 when one
// does not, 4 without a sandbox. Only the tests use it.

#include <algorithm>
#include <cctype>
#include <filesystem>
#include <functional>
#include <fstream>
#include <fcntl.h>
#include <unistd.h>
#include <iostream>
#include <map>
#include <memory>
#include <stdexcept>
#include <variant>
#include <sstream>

#include "astjson.h"
#include "emit.h"
#include "request.h"
#include "sandbox.h"
#include "slang/diagnostics/PreprocessorDiags.h"
#include "slang/driver/CompatSettings.h"
#include "slang/numeric/Time.h"
#include "slang/parsing/Lexer.h"
#include "slang/parsing/Parser.h"
#include "slang/util/LanguageVersion.h"
#include "slang/ast/Compilation.h"
#include "slang/parsing/Preprocessor.h"
#include "slang/syntax/SyntaxTree.h"
#include "slang/syntax/SyntaxVisitor.h"
#include "slang/text/SourceManager.h"
#include "slang/util/Bag.h"

#ifndef SC_WORKER_VERSION
#error "SC_WORKER_VERSION must be defined"
#endif

namespace fs = std::filesystem;

namespace {

constexpr int kExitInvalid = 2;
constexpr int kExitInternal = 1;
constexpr int kExitNoSandbox = 4;
// `--ast-json` found errors: slang's, or the worker's own. The file is written all the same.
constexpr int kExitErrors = 3;

// The parses of the sources after the first one. Each parse resolves the misses of one level
// of nested includes whose spelling needs normalising (`../inc/x.svh` from `inc/y.svh`), so
// the cap is the depth of such a nesting that the worker follows. Real headers nest a few
// levels; a chain of 200 levels of `../inc/hN.svh` took 31 s, one parse per level. At the
// cap the worker stops and reports the misses it left (`IncludeChainTooDeep`). 8 parses cost
// 9 times a single parse, and the fixture `include_chain_deep` ends in well under a second.
constexpr int kMaxReparses = 8;

int usage() {
    std::cerr << "usage: sc-slang-worker --request bundle.json (--out exchange.json | --ast-json ast.json)\n"
                 "                       [--sandbox-report sandbox.txt] [--sandbox seccomp]\n"
                 "       sc-slang-worker --sandbox-probe [--sandbox seccomp]\n"
                 "       sc-slang-worker --list-kinds | --version\n";
    return kExitInvalid;
}

bool readFile(const std::string& path, std::string& out) {
    std::ifstream in(path, std::ios::binary);
    if (!in) return false;
    std::ostringstream ss;
    ss << in.rdbuf();
    out = ss.str();
    return true;
}

// Counts the regions that a translate-off comment skipped. The lexer keeps a region, the
// comment that starts it included, as one disabled-text trivia; the text that an inactive
// `ifdef branch skips is the same kind of trivia, so the count looks at the first two words
// of the comment, as the lexer does.
struct SkippedRegions : slang::syntax::SyntaxVisitor<SkippedRegions> {
    explicit SkippedRegions(const std::vector<sc::TranslateOffFormat>& formats) : formats(formats) {}
    size_t count = 0;
    void visitToken(slang::parsing::Token t) {
        using slang::parsing::TriviaKind;
        for (auto& tr : t.trivia())
            if (tr.kind == TriviaKind::DisabledText && startsRegion(tr.getRawText())) count++;
    }

private:
    const std::vector<sc::TranslateOffFormat>& formats;
    bool startsRegion(std::string_view text) const {
        if (text.size() < 2 || text[0] != '/' || (text[1] != '/' && text[1] != '*')) return false;
        size_t i = 2;
        auto word = [&]() {
            while (i < text.size() && (text[i] == ' ' || text[i] == '\t')) i++;
            size_t start = i;
            while (i < text.size() &&
                   (std::isalnum(static_cast<unsigned char>(text[i])) || text[i] == '_' || text[i] == '-'))
                i++;
            return text.substr(start, i - start);
        };
        std::string_view first = word();
        std::string_view second = word();
        for (auto& f : formats)
            if (first == f.common && second == f.start) return true;
        return false;
    }
};

// "a, b or c" of the words in `words`.
std::string orList(const std::vector<std::string>& words) {
    std::string out;
    for (size_t i = 0; i < words.size(); i++) {
        if (i != 0) out += i + 1 == words.size() ? " or " : ", ";
        out += words[i];
    }
    return out;
}

// The words of the formats of the bundle for the note of `translate_off`: the common words in
// the order of the formats, then the start words, last in the alphabet first.
std::string formatWords(const std::vector<sc::TranslateOffFormat>& formats) {
    if (formats.empty()) return "no format";
    std::vector<std::string> commons, starts;
    for (auto& f : formats) {
        if (std::find(commons.begin(), commons.end(), f.common) == commons.end()) commons.push_back(f.common);
        if (std::find(starts.begin(), starts.end(), f.start) == starts.end()) starts.push_back(f.start);
    }
    std::sort(starts.begin(), starts.end(), std::greater<std::string>());
    return orList(commons) + ", then " + orList(starts);
}

// One definition text: "NAME=VALUE", with an empty value for a define that has none.
std::string predefine(const sc::Define& d) { return d.name + "=" + d.value.value_or(""); }

// One parse of the sources: the source manager, the trees and the includes that failed.
struct Parsed {
    std::unique_ptr<slang::SourceManager> sm;
    std::vector<std::shared_ptr<slang::syntax::SyntaxTree>> trees;
    sc::FileTable files;
    // The names under which a file of the request is known: its logical path and every
    // spelling of an include that resolved to it, with the index in the table of files.
    std::map<std::string, uint32_t> index;
    // An include that no buffer answered: the including file, the path as written and where.
    struct Miss {
        std::string from;
        std::string path;
        slang::SourceLocation at;
    };
    std::vector<Miss> misses;
};

// Parses the request. `aliases` are extra spellings of files of the request, each with the
// index of the file it names.
Parsed parseAll(const sc::Request& req, const sc::FileTable& table,
                const std::map<std::string, uint32_t>& aliases,
                const slang::Bag& bag, bool incDirFirst) {
    using namespace slang;
    Parsed p;
    p.sm = std::make_unique<SourceManager>();
    p.sm->setDisableProximatePaths(true);
    p.sm->setIncDirFirst(incDirFirst);
    p.files = table;
    std::vector<SourceBuffer> sourceBuffers;
    auto fileIndex = [&](const std::string& path) {
        return static_cast<uint32_t>(
            std::lower_bound(table.paths.begin(), table.paths.end(), path) - table.paths.begin());
    };
    for (auto& h : req.headers) {
        SourceBuffer b = p.sm->assignText(h.path, h.text);
        p.files.byBuffer[b.id.getId()] = fileIndex(h.path);
        p.index[h.path] = fileIndex(h.path);
    }
    for (auto& s : req.sources) {
        SourceBuffer b = p.sm->assignText(s.path, s.text);
        p.files.byBuffer[b.id.getId()] = fileIndex(s.path);
        p.index[s.path] = fileIndex(s.path);
        sourceBuffers.push_back(b);
    }
    // A spelling of an include that names a file of the request, under that spelling.
    auto textOf = [&](uint32_t file) -> const std::string& {
        const std::string& path = table.paths[file];
        for (auto& h : req.headers)
            if (h.path == path) return h.text;
        for (auto& s : req.sources)
            if (s.path == path) return s.text;
        throw std::logic_error("no text for " + path);
    };
    for (auto& [spelling, file] : aliases) {
        SourceBuffer b = p.sm->assignText(spelling, textOf(file));
        p.files.byBuffer[b.id.getId()] = file;
        p.index[spelling] = file;
    }
    if (req.perFile) {
        for (auto& b : sourceBuffers) p.trees.push_back(syntax::SyntaxTree::fromBuffer(b, *p.sm, bag));
    } else {
        p.trees.push_back(syntax::SyntaxTree::fromBuffers(sourceBuffers, *p.sm, bag));
    }
    for (auto& t : p.trees) {
        for (auto& d : t->diagnostics()) {
            if (d.code != diag::CouldNotOpenIncludeFile || d.args.empty()) continue;
            auto* path = std::get_if<std::string>(&d.args[0]);
            if (!path) continue;
            SourceLocation at = p.sm->getFullyExpandedLoc(d.location);
            p.misses.push_back({std::string(p.sm->getRawFileName(at.buffer())), *path, d.location});
        }
    }
    return p;
}

// The spellings under which slang looks an include up, in its order: relative to the directory
// of the including file, then to each include directory (the other way round with `incDirFirst`,
// the search order of `--compat=vcs`). It does not normalise them.
std::vector<std::string> spellingsOf(const std::string& from, const std::string& path, bool incDirFirst,
                                     const std::vector<std::string>& includeDirs) {
    std::vector<std::string> out;
    fs::path p(path);
    if (p.is_absolute()) return out;
    std::string local = (fs::path(from).parent_path() / p).string();
    if (!incDirFirst) out.push_back(local);
    for (auto& d : includeDirs) out.push_back((fs::path(d) / p).string());
    if (incDirFirst) out.push_back(local);
    return out;
}

// The command line option of slang that sets `flag`, for the note of compat mode.
const char* flagOption(slang::ast::CompilationFlags flag) {
    using slang::ast::CompilationFlags;
    switch (flag) {
    case CompilationFlags::AllowHierarchicalConst: return "--allow-hierarchical-const";
    case CompilationFlags::RelaxEnumConversions: return "--relax-enum-conversions";
    case CompilationFlags::AllowUseBeforeDeclare: return "--allow-use-before-declare";
    case CompilationFlags::RelaxStringConversions: return "--relax-string-conversions";
    case CompilationFlags::AllowRecursiveImplicitCall: return "--allow-recursive-implicit-call";
    case CompilationFlags::AllowBareValParamAssignment: return "--allow-bare-value-param-assigment";
    case CompilationFlags::AllowSelfDeterminedStreamConcat:
        return "--allow-self-determined-stream-concat";
    case CompilationFlags::AllowMergingAnsiPorts: return "--allow-merging-ansi-ports";
    case CompilationFlags::AllowArrayConcatAssignPattern:
        return "--allow-array-concat-assign-pattern";
    case CompilationFlags::AllowLibModuleRedefinition: return "--allow-lib-module-redef";
    case CompilationFlags::AllowCrossAutoBinMax: return "--allow-cross-auto-bin-max";
    case CompilationFlags::InferInputPortsAsVars: return "--infer-input-ports-as-vars";
    default: return "a flag that this worker does not name";
    }
}

bool leavesBundle(const std::string& spelling) {
    std::string norm = fs::path(spelling).lexically_normal().generic_string();
    return norm == ".." || norm.compare(0, 3, "../") == 0;
}

// An include of a path that is not in the bundle fails in slang, and slang's error stands. The
// worker adds its own error when the path could never be in the bundle.
//
// slang does not normalise the spelling of an include and has no file for a spelling it does
// not hold, so an include like `../inc/x.svh` from `inc/y.svh` is a miss. A miss is resolved
// when the spelling normalises to a file of the request, the file is registered under the
// spelling and the sources are parsed again. That new buffer can hold includes that are
// misses in turn, so the parse repeats, at most `kMaxReparses` times. A miss that is still
// resolvable after the last parse is `IncludeChainTooDeep`. A chain that includes itself ends
// at the include depth limit of slang, which is an error of its own.
//
// With `astJson` the same request is read and the same options are set, and the output is
// slang's own AST JSON (`astjson.cpp`); the emitter is not called.
int run(const std::string& requestPath, const std::string& outPath, bool astJson,
        const std::string& reportPath, sc::SandboxChoice sandbox) {
    // The output exists, empty, before anything else can fail, and stays open: the sandbox
    // below allows no new file.
    std::ofstream outFile(outPath, std::ios::binary | std::ios::trunc);
    if (!outFile) {
        std::cerr << "cannot create " << outPath << "\n";
        return kExitInvalid;
    }
    // A second descriptor of the same file, for `ftruncate`: a file opened before the sandbox
    // keeps the right to be truncated, a file opened after it is denied. Only `--ast-json`
    // truncates, when it has to leave no output.
    int truncateFd = astJson ? ::open(outPath.c_str(), O_WRONLY | O_CLOEXEC) : -1;
    if (astJson && truncateFd < 0) {
        std::cerr << "cannot open " << outPath << " again\n";
        return kExitInvalid;
    }
    // The report of the sandbox is opened before the sandbox too.
    std::ofstream report;
    if (!reportPath.empty()) {
        report.open(reportPath, std::ios::binary | std::ios::trunc);
        if (!report) {
            std::cerr << "cannot create " << reportPath << "\n";
            return kExitInvalid;
        }
    }
    std::string bytes;
    if (!readFile(requestPath, bytes)) {
        std::cerr << "cannot read " << requestPath << "\n";
        return kExitInvalid;
    }
    sc::Request req;
    try {
        req = sc::parseRequest(bytes);
    } catch (const sc::RequestError& e) {
        std::cerr << "invalid request: " << e.what() << "\n";
        return kExitInvalid;
    }

    // From here on the worker cannot open any file. It does not run without the sandbox.
    std::string used;
    if (std::string why = sc::denyFileAccess(sandbox, used); !why.empty()) {
        std::cerr << "cannot deny file access (Landlock or seccomp on Linux, the sandbox of "
                     "macOS): " << why << "\n";
        return kExitNoSandbox;
    }
    if (report.is_open()) {
        report << used << "\n";
        report.close();
        if (!report) {
            std::cerr << "cannot write " << reportPath << "\n";
            return kExitInternal;
        }
    }

    using namespace slang;
    sc::FileTable table;
    for (auto* v : {&req.sources, &req.headers})
        for (auto& f : *v) table.paths.push_back(f.path);
    std::sort(table.paths.begin(), table.paths.end());
    if (std::adjacent_find(table.paths.begin(), table.paths.end()) != table.paths.end()) {
        std::cerr << "invalid request: two files have the same logical path\n";
        return kExitInvalid;
    }

    Bag bag;
    parsing::PreprocessorOptions pp;
    pp.languageVersion = req.settings.languageVersion;
    for (auto& d : req.defines) pp.predefines.push_back(predefine(d));
    // `read_slang` defines the macro of `synthesis_macro` unless told not to; a define of the
    // request with the same name wins.
    bool synthesisByRequest = false;
    for (auto& d : req.defines)
        if (d.name == req.settings.synthesisName) synthesisByRequest = true;
    if (req.options.synthesisDefine && !synthesisByRequest)
        pp.predefines.push_back(req.settings.synthesisMacro);
    for (auto& d : req.includeDirs) pp.additionalIncludePaths.emplace_back(d);
    bag.set(pp);
    parsing::LexerOptions lo;
    lo.languageVersion = req.settings.languageVersion;
    // `--compat=vcs` of the slang driver also lets a macro continuation have a trailing space.
    lo.allowMacroTrailingSpace = req.options.compatVcs;
    if (req.options.translateOff)
        for (auto& f : req.settings.translateOffFormats)
            lo.commentHandlers[f.common][f.start] =
                parsing::CommentHandler(parsing::CommentHandler::TranslateOff, f.end);
    bag.set(lo);
    parsing::ParserOptions po;
    po.languageVersion = req.settings.languageVersion;
    bag.set(po);

    ast::CompilationOptions co;
    co.languageVersion = req.settings.languageVersion;
    // An instance of an undefined module is a library cell, not an error.
    if (req.settings.ignoreUnknownModules) co.flags |= ast::CompilationFlags::IgnoreUnknownModules;
    co.maxInstanceDepth = req.limits.maxHierarchyDepth;
    co.maxCheckerInstanceDepth = req.limits.maxCheckerInstanceDepth;
    co.maxGenerateSteps = req.limits.maxGenerateSteps;
    co.maxConstexprDepth = req.limits.maxConstexprDepth;
    co.maxConstexprSteps = req.limits.maxConstexprSteps;
    co.maxConstantSize = req.limits.maxConstantSize;
    co.maxDefParamSteps = req.limits.maxDefparamSteps;
    co.maxDefParamBlocks = req.limits.maxDefparamBlocks;
    co.maxInstanceArray = req.limits.maxInstanceArray;
    co.maxEnumValues = req.limits.maxEnumValues;
    co.maxRecursiveClassSpecialization = req.limits.maxRecursiveClassSpecialization;
    co.errorLimit = req.limits.errorLimit;
    // The options of the request. The notes say what each one lets slang accept.
    std::vector<sc::WorkerDiag> notes;
    if (req.options.compatVcs) {
        slang::driver::CompatSettings compat;
        compat.setMode(slang::driver::CompatMode::Vcs);
        std::string flags;
        for (auto flag : compat.getCompilationFlags()) {
            co.flags |= flag;
            if (!flags.empty()) flags += ", ";
            flags += flagOption(flag);
        }
        sc::WorkerDiag w;
        w.name = "CompatModeApplied";
        w.sev = "note";
        w.msg = "compat mode vcs: slang accepts what other tools accept and IEEE 1800-2023 does "
                "not (" + flags + "), ignores some of its warnings, takes a space after the "
                "backslash of a macro line continuation and searches the include directories "
                "before the directory of the including file; the analysis option "
                "--allow-multi-driven-locals has no effect, because the worker runs no analysis";
        notes.push_back(std::move(w));
    }
    if (req.options.allowUseBeforeDeclare) {
        // Compat mode vcs sets this flag too, and its note says so.
        co.flags |= ast::CompilationFlags::AllowUseBeforeDeclare;
    }
    if (req.options.allowUseBeforeDeclare && !req.options.compatVcs) {
        sc::WorkerDiag w;
        w.name = "UseBeforeDeclareAllowed";
        w.sev = "note";
        w.msg = "a name may be used before its declaration (--allow-use-before-declare of slang); "
                "IEEE 1800-2023 does not allow it, and such a name binds to that declaration, "
                "not to a declaration of an outer scope";
        notes.push_back(std::move(w));
    }
    {
        auto ts = TimeScale::fromString(req.settings.defaultTimescale);
        if (!ts) {
            std::cerr << "invalid request: setting `default_timescale` is not a time scale\n";
            return kExitInvalid;
        }
        co.defaultTimeScale = ts;
    }
    for (auto& t : req.top) co.topModules.emplace(t);
    for (auto& p : req.params) co.paramOverrides.push_back(p.name + "=" + p.value);
    bag.set(co);

    std::map<std::string, uint32_t> aliases;
    Parsed parsed;
    // The spellings of a miss that name a file of the request and that no buffer holds yet.
    auto resolvable = [&](const Parsed& p, const Parsed::Miss& m) {
        std::vector<std::pair<std::string, uint32_t>> out;
        for (auto& sp : spellingsOf(m.from, m.path, req.options.compatVcs, req.includeDirs)) {
            if (p.index.count(sp)) continue;
            std::string norm = fs::path(sp).lexically_normal().generic_string();
            auto it = std::lower_bound(table.paths.begin(), table.paths.end(), norm);
            if (it == table.paths.end() || *it != norm) continue;
            out.emplace_back(sp, static_cast<uint32_t>(it - table.paths.begin()));
        }
        return out;
    };
    bool tooDeep = false;
    for (int round = 0;; round++) {
        parsed = parseAll(req, table, aliases, bag, req.options.compatVcs);
        bool added = false;
        for (auto& m : parsed.misses)
            for (auto& [sp, file] : resolvable(parsed, m)) {
                if (round < kMaxReparses) aliases[sp] = file;
                added = true;
            }
        if (!added) break;
        if (round == kMaxReparses) {
            tooDeep = true;
            break;
        }
    }

    // The buffers that the includes made name files of the request.
    SourceManager& sm = *parsed.sm;
    for (auto id : sm.getAllBuffers()) {
        auto it = parsed.index.find(std::string(sm.getRawFileName(id)));
        if (it != parsed.index.end()) parsed.files.byBuffer[id.getId()] = it->second;
    }

    // An include that stays a miss is slang's error. The worker names the ones that could
    // never be in the bundle: an absolute path, and a path that leaves the bundle.
    std::vector<sc::WorkerDiag> extra;
    std::vector<slang::SourceLocation> suppressed;
    auto spanAt = [&](sc::WorkerDiag& w, slang::SourceLocation at) {
        SourceLocation o = sm.getFullyOriginalLoc(at);
        if (auto f = parsed.files.byBuffer.find(o.buffer().getId()); f != parsed.files.byBuffer.end()) {
            w.hasSpan = true;
            w.file = f->second;
            w.start = w.end = static_cast<uint32_t>(o.offset());
        }
    };
    for (auto& m : parsed.misses) {
        std::string why;
        if (fs::path(m.path).is_absolute()) {
            why = "an absolute path";
        } else {
            // The spelling relative to the including file decides, in either search order.
            auto sps = spellingsOf(m.from, m.path, false, req.includeDirs);
            if (!sps.empty() && leavesBundle(sps.front())) why = "a path that leaves the bundle";
        }
        if (why.empty()) {
            if (tooDeep && !resolvable(parsed, m).empty()) {
                sc::WorkerDiag w;
                w.name = "IncludeChainTooDeep";
                w.msg = "the `include of \"" + m.path + "\" is not followed: includes whose spelling "
                        "needs normalising are followed " + std::to_string(kMaxReparses) +
                        " levels deep";
                spanAt(w, m.at);
                extra.push_back(std::move(w));
            }
            continue;
        }
        // slang's own error would say why the open failed ("Permission denied" or "No such
        // file"), which tells whether a file of the host exists. Only the worker's error stays.
        suppressed.push_back(m.at);
        sc::WorkerDiag w;
        w.name = "IncludeOutsideBundle";
        w.msg = fs::path(m.path).is_absolute()
                    ? "an `include of " + why + " is refused; only files of the request can be included"
                    : "the `include of \"" + m.path + "\" is refused: " + why +
                          "; only files of the request can be included";
        spanAt(w, m.at);
        extra.push_back(std::move(w));
    }

    if (req.options.translateOff) {
        SkippedRegions regions(req.settings.translateOffFormats);
        for (auto& t : parsed.trees) t->root().visit(regions);
        sc::WorkerDiag w;
        w.name = "TranslateOffApplied";
        w.sev = "note";
        w.msg = "text between a start and an end comment is skipped, as read_slang does "
                "(--translate-off-format of slang: " + formatWords(req.settings.translateOffFormats) +
                "): " + std::to_string(regions.count) +
                (regions.count == 1 ? " region" : " regions") +
                " skipped, an included file once for each inclusion";
        notes.push_back(std::move(w));
    }
    if (req.options.synthesisDefine) {
        std::string list;
        for (auto& d : req.defines) {
            if (!list.empty()) list += ", ";
            list += d.name + (d.value ? "=" + *d.value : "");
        }
        if (!synthesisByRequest) list += (list.empty() ? "" : ", ") + req.settings.synthesisMacro;
        sc::WorkerDiag w;
        w.name = "SynthesisDefineApplied";
        w.sev = "note";
        w.msg = synthesisByRequest
                    ? "the macro " + req.settings.synthesisName + " is defined by the request, which wins; defines in effect: " + list
                    : "the macro " + req.settings.synthesisName + " is defined as " +
                          req.settings.synthesisMacro.substr(req.settings.synthesisName.size() + 1) +
                          ", as read_slang does; defines in effect: " + list;
        notes.push_back(std::move(w));
    }

    ast::Compilation compilation(bag);
    for (auto& t : parsed.trees) compilation.addSyntaxTree(t);

    if (astJson) {
        // The errors of the exchange mode (slang's and the worker's own) are the errors here:
        // each one on standard error, a count, and exit code 3. `extra` holds only errors now.
        size_t errors = sc::reportAstErrors(compilation, sm, req.options.compatVcs, suppressed, std::cerr);
        for (auto& w : extra) {
            std::cerr << "error: " << w.name << ": " << w.msg << "\n";
            errors++;
        }
        std::string astProblem;
        if (!sc::writeAstJson(compilation, outFile, astProblem)) {
            // The text may hold slots that were not filled, or a type name that is not
            // renumbered: no consumer may read it.
            std::cerr << "error: " << astProblem << "\n";
            errors++;
            outFile.flush();
            if (ftruncate(truncateFd, 0) != 0) {
                std::cerr << "cannot empty " << outPath << "\n";
                return kExitInternal;
            }
        }
        outFile.flush();
        if (!outFile) {
            std::cerr << "cannot write " << outPath << "\n";
            return kExitInternal;
        }
        if (errors != 0) {
            std::cerr << errors << (errors == 1 ? " error" : " errors") << "\n";
            return kExitErrors;
        }
        return 0;
    }

    for (auto& n : notes) extra.push_back(std::move(n));
    std::string out = sc::emitExchange(compilation, sm, parsed.files, SC_WORKER_VERSION,
                                       req.limits.errorLimit, req.options.compatVcs, extra,
                                       suppressed);
    outFile.write(out.data(), static_cast<std::streamsize>(out.size()));
    outFile.flush();
    if (!outFile) {
        std::cerr << "cannot write " << outPath << "\n";
        return kExitInternal;
    }
    return 0;
}

} // namespace

int main(int argc, char** argv) {
    std::string request, out, report;
    bool list = false, version = false, probe = false, astJson = false;
    sc::SandboxChoice sandbox = sc::SandboxChoice::LandlockFirst;
    for (int i = 1; i < argc; i++) {
        std::string a = argv[i];
        if (a == "--request" && i + 1 < argc) request = argv[++i];
        else if (a == "--out" && i + 1 < argc) out = argv[++i];
        else if (a == "--ast-json" && i + 1 < argc) {
            out = argv[++i];
            astJson = true;
        } else if (a == "--sandbox-report" && i + 1 < argc) report = argv[++i];
        else if (a == "--sandbox" && i + 1 < argc && std::string(argv[i + 1]) == "seccomp") {
            sandbox = sc::SandboxChoice::SeccompOnly;
            i++;
        } else if (a == "--sandbox-probe") probe = true;
        else if (a == "--list-kinds") list = true;
        else if (a == "--version") version = true;
        else return usage();
    }
    try {
        if (version) {
            std::cout << SC_WORKER_VERSION << "\n";
            return 0;
        }
        if (list) {
            sc::listKinds(std::cout);
            return 0;
        }
        if (probe) {
            if (!request.empty() || !out.empty() || !report.empty()) return usage();
            return sc::sandboxProbe(sandbox, std::cout);
        }
        if (request.empty() || out.empty()) return usage();
        return run(request, out, astJson, report, sandbox);
    } catch (const std::exception& e) {
        std::cerr << "internal error: " << e.what() << "\n";
        return kExitInternal;
    }
}
