#include "astjson.h"

#include <algorithm>
#include <iostream>
#include <streambuf>
#include <string>
#include <string_view>
#include <unordered_map>
#include <vector>

#include "slang/ast/ASTSerializer.h"
#include "slang/ast/symbols/CompilationUnitSymbols.h"
#include "slang/diagnostics/DiagnosticEngine.h"
#include "slang/diagnostics/Diagnostics.h"
#include "slang/diagnostics/LookupDiags.h"
#include "slang/diagnostics/PreprocessorDiags.h"
#include "slang/driver/CompatSettings.h"
#include "slang/text/Json.h"

namespace sc {

namespace {

bool isDigit(char c) { return c >= '0' && c <= '9'; }

// The members of the serializer (ASTSerializer.cpp, slang 12.1) that hold an address.
//
// A number: `addr` (`write("addr", uintptr_t(&elem))`).
//
// A string `<address> <name>` (`writeLink`, which writes the address of the symbol and its name,
// and `visit` of a type, which writes the type printed with its typedefs, enums and classes as
// links: `TypePrinter` puts `<address> ` in front of the name). `writeLink` is called with these
// member names: symbol, member, package, internalSymbol, target, subroutine, primitiveType,
// pathSource, pathDest, modport, loopVariable, instance, import, ifaceInstance, genericClass,
// formal, firstProduction, field, definition, defaultNetType, coverpoint, checker, body, block
// and baseGroup. A type is written as the value of these members: type, baseType, elementType,
// indexType, returnType, targetType and target (the places where the serializer passes a type
// to `write`), and netType.
//
// Nothing else is an address. A number or string of any other member is the design (a constant,
// a name, a string parameter) and passes through unchanged, whatever it looks like.
const char* const kLinkMembers[] = {
    "symbol",       "member",      "package",         "internalSymbol", "target",
    "subroutine",   "primitiveType", "pathSource",    "pathDest",       "modport",
    "loopVariable", "instance",    "import",          "ifaceInstance",  "genericClass",
    "formal",       "firstProduction", "field",       "definition",     "defaultNetType",
    "coverpoint",   "checker",     "body",            "block",          "baseGroup",
    "type",         "baseType",    "elementType",     "indexType",      "returnType",
    "targetType",   "netType",
};

bool isLinkMember(const std::string& name) {
    for (auto* m : kLinkMembers)
        if (name == m) return true;
    return false;
}

// A stream buffer that reads the JSON text the serializer writes as tokens and replaces each
// address by its number in the order of first appearance (1, 2, ...). It knows which member it
// is in: the number of `addr`, and the leading digits of a string `<digits> <name>` that is the
// value of a member of kLinkMembers. Every other byte passes through. The same address is the
// same number wherever it stands. The state lives across writes, so a token may be cut by one.
//
// A type printed with parameters (`C#(...)`, a class specialization) may hold another link in
// its list, in the form the printer uses for a parameter value too, so it cannot be told from a
// string of the design by its text. Such a type name is not renumbered inside; `nested()` says
// that one was seen, and the caller reports an error.
class AddrBuf : public std::streambuf {
public:
    explicit AddrBuf(std::ostream& sink) : sink_(sink) {}

    bool nested() const { return nested_; }

protected:
    std::streamsize xsputn(const char* s, std::streamsize n) override {
        for (std::streamsize i = 0; i < n; i++) put(s[i]);
        return n;
    }
    int_type overflow(int_type c) override {
        if (!traits_type::eq_int_type(c, traits_type::eof())) put(traits_type::to_char_type(c));
        return traits_type::not_eof(c);
    }

private:
    struct Level {
        bool object = false;
        bool expectKey = false;
        std::string key;
    };

    // What the current string is.
    enum class Str { None, Key, Plain, Link };

    void put(char c) {
        if (str_ != Str::None) {
            inString(c);
            return;
        }
        if (inNumber_) {
            if (isDigit(c) || c == '.' || c == 'e' || c == 'E' || c == '+' || c == '-') {
                number_ += c;
                return;
            }
            endNumber();
        }
        switch (c) {
        case '{':
            stack_.push_back({true, true, {}});
            break;
        case '[':
            stack_.push_back({false, false, {}});
            break;
        case '}':
        case ']':
            if (!stack_.empty()) stack_.pop_back();
            break;
        case ':':
            if (!stack_.empty()) stack_.back().expectKey = false;
            break;
        case ',':
            if (!stack_.empty() && stack_.back().object) stack_.back().expectKey = true;
            break;
        case '"':
            beginString();
            return;
        default:
            if (isDigit(c) || c == '-') {
                inNumber_ = true;
                number_.assign(1, c);
                return;
            }
        }
        sink_.put(c);
    }

    // The member whose value is being read, or empty (an element of an array, the top level).
    std::string valueMember() const {
        if (stack_.empty() || !stack_.back().object) return {};
        return stack_.back().key;
    }

    void beginString() {
        sink_.put('"');
        escape_ = false;
        digits_.clear();
        renumbered_ = false;
        prev_ = 0;
        if (!stack_.empty() && stack_.back().object && stack_.back().expectKey) {
            str_ = Str::Key;
            stack_.back().key.clear();
        } else {
            str_ = isLinkMember(valueMember()) ? Str::Link : Str::Plain;
            prefix_ = str_ == Str::Link;
        }
    }

    void inString(char c) {
        if (str_ == Str::Link && prefix_) {
            if (isDigit(c)) {
                digits_ += c;
                return;
            }
            prefix_ = false;
            if (c == ' ' && !digits_.empty()) {
                sink_ << idOf(digits_);
                renumbered_ = true;
            } else {
                sink_ << digits_;
            }
            digits_.clear();
        }
        if (str_ == Str::Key && !escape_ && c != '"') stack_.back().key += c;
        if (renumbered_ && !escape_ && prev_ == '#' && c == '(') nested_ = true;
        prev_ = c;
        sink_.put(c);
        if (escape_) {
            escape_ = false;
        } else if (c == '\\') {
            escape_ = true;
        } else if (c == '"') {
            str_ = Str::None;
            if (!stack_.empty() && stack_.back().object) stack_.back().expectKey = false;
        }
    }

    void endNumber() {
        inNumber_ = false;
        bool address = valueMember() == "addr" && !number_.empty();
        for (char d : number_) address = address && isDigit(d);
        if (address)
            sink_ << idOf(number_);
        else
            sink_ << number_;
    }

    size_t idOf(const std::string& address) {
        return ids_.try_emplace(address, ids_.size() + 1).first->second;
    }

    std::ostream& sink_;
    std::vector<Level> stack_;
    Str str_ = Str::None;
    bool escape_ = false;
    bool prefix_ = false;
    bool renumbered_ = false;
    bool nested_ = false;
    char prev_ = 0;
    std::string digits_;
    bool inNumber_ = false;
    std::string number_;
    std::unordered_map<std::string, size_t> ids_;
};

// The body of `printASTJson` of the slang driver (`tools/driver/slang_main.cpp`) for an empty
// scope list, with source information and detailed types, to `out`. A fresh serializer: its
// set of printed enums starts empty, so both passes write the same text.
void serializeTo(slang::ast::Compilation& compilation,
                 const std::vector<const slang::ast::Symbol*>& definitions, std::ostream& out) {
    using namespace slang;
    using namespace slang::ast;
    JsonWriter writer;
    writer.setPrettyPrint(true);
    ASTSerializer serializer(compilation, writer);
    serializer.setIncludeSourceInfo(true);
    serializer.setDetailedTypeInfo(true);
    serializer.setTryConstantFold(false);

    serializer.startObject();
    serializer.writeProperty("design");
    serializer.serialize(compilation.getRoot());
    writer.flushTo(out);

    serializer.writeProperty("definitions");
    serializer.startArray();
    for (auto def : definitions) {
        serializer.serialize(*def);
        writer.flushTo(out);
    }
    serializer.endArray();
    serializer.endObject();

    writer.writeNewLine();
    writer.flushTo(out);
}

} // namespace

bool writeAstJson(slang::ast::Compilation& compilation, std::ostream& out) {
    // The driver reports the diagnostics, and so elaborates every scope, before it serializes.
    compilation.getAllDiagnostics();

    // `getDefinitions` orders by name; definitions of one name (a nested module of two parents)
    // come in the order of a hash map of pointers, so they are ordered by where they stand.
    std::vector<const slang::ast::Symbol*> definitions = compilation.getDefinitions();
    std::stable_sort(definitions.begin(), definitions.end(),
                     [](const slang::ast::Symbol* a, const slang::ast::Symbol* b) {
                         if (a->name != b->name) return a->name < b->name;
                         auto bufA = a->location.buffer().getId(), bufB = b->location.buffer().getId();
                         if (bufA != bufB) return bufA < bufB;
                         return a->location.offset() < b->location.offset();
                     });

    AddrBuf renumber(out);
    std::ostream numbered(&renumber);
    serializeTo(compilation, definitions, numbered);
    return !renumber.nested();
}

size_t reportAstErrors(slang::ast::Compilation& compilation, slang::SourceManager& sm,
                       bool compatVcs, const std::vector<slang::SourceLocation>& suppressed,
                       std::ostream& err) {
    using namespace slang;
    DiagnosticEngine engine(sm);
    if (compatVcs) {
        slang::driver::CompatSettings compat;
        compat.setMode(slang::driver::CompatMode::Vcs);
        compat.configureDiagnostics(engine);
    }
    size_t errors = 0;
    for (auto& d : compilation.getAllDiagnostics()) {
        DiagnosticSeverity sev = engine.getSeverity(d.code, d.location);
        if (sev == DiagnosticSeverity::Ignored) continue;
        if (d.code == diag::CouldNotOpenIncludeFile &&
            std::find(suppressed.begin(), suppressed.end(), d.location) != suppressed.end())
            continue;
        bool isError = sev == DiagnosticSeverity::Error || sev == DiagnosticSeverity::Fatal ||
                       d.code == diag::Redefinition || d.code == diag::RedefinitionDifferentType;
        if (!isError) continue;
        errors++;
        err << "error: " << toString(d.code) << ": " << engine.formatMessage(d);
        if (d.location.valid()) {
            SourceLocation o = sm.getFullyOriginalLoc(d.location);
            err << " at " << sm.getFileName(o) << ":" << sm.getLineNumber(o) << ":"
                << sm.getColumnNumber(o);
        }
        err << "\n";
    }
    if (compilation.hasFatalErrors()) {
        err << "error: slang stopped before it visited the whole design; later errors are not shown\n";
        errors++;
    }
    return errors;
}

} // namespace sc
