#include "astjson.h"

#include <algorithm>
#include <deque>
#include <iostream>
#include <span>
#include <streambuf>
#include <string>
#include <string_view>
#include <unordered_map>
#include <unordered_set>
#include <vector>

#include "slang/ast/ASTSerializer.h"
#include "slang/ast/ASTVisitor.h"
#include "slang/ast/expressions/ConversionExpression.h"
#include "slang/ast/symbols/AttributeSymbol.h"
#include "slang/ast/symbols/BlockSymbols.h"
#include "slang/ast/types/AllTypes.h"
#include "slang/ast/types/Type.h"
#include "slang/ast/symbols/CompilationUnitSymbols.h"
#include "slang/diagnostics/DiagnosticEngine.h"
#include "slang/diagnostics/Diagnostics.h"
#include "slang/diagnostics/ExpressionsDiags.h"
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

// The name of the marker attribute that carries the kind of a conversion through the serializer.
constexpr const char* kConversionMarker = "sc.conversionKind";

// The member that stands for the kind of a conversion in the first pass: `"conversionKind": ` and
// a slot of 17 characters (the width of `"StreamingConcat"`) and a comma. The slot holds the number
// of the conversion (twelve digits in quotes, then spaces); the second pass writes the kind over
// it, left aligned, padded with spaces (white space before a comma is JSON).
constexpr size_t kSlotWidth = 17;
constexpr std::string_view kSlotKey = "\"conversionKind\": ";

// Puts a marker attribute on every conversion expression of the design: slang's serializer does
// not write `ConversionExpression::conversionKind`, and writes the attributes of an expression.
// ConvBuf reads the marker in the second pass. The walk changes what slang has computed (it asks
// for values that the serializer asks for later, and an expression that has a value writes it),
// so the first pass, whose text is the output, runs before it. The attributes live in `store`,
// which must outlive the serialization. An attribute the design has on the expression stays.
//
// The walk can miss a conversion: the serializer writes expressions from members that the
// visitor of slang does not follow (the port connections, the enum values, the generate loops and
// conditions and the fields of struct types are handled below), and any construct whose members
// are added to slang later is a gap until a handler is added. A miss is not guessed: the second
// pass finds the conversion without a marker, `writeAstJson` fails with the source position, and
// the worker empties the output file and exits with 3. Known gap: a struct with a field that has
// an initial value, when the struct is only the default of a type parameter (the probe
// `conversions` of `cargo xtask frontend check` keeps it).
class ConversionMarker
    : public slang::ast::ASTVisitor<ConversionMarker, slang::ast::VisitFlags::AllGood |
                                                          slang::ast::VisitFlags::Bad> {
public:
    ConversionMarker(slang::ast::Compilation& compilation,
                     std::deque<std::vector<const slang::ast::AttributeSymbol*>>& store)
        : compilation_(compilation), store_(store) {}

    size_t marked() const { return seen_.size(); }

    void handle(const slang::ast::ConversionExpression& expr) {
        if (seen_.insert(&expr).second) {
            std::vector<const slang::ast::AttributeSymbol*> all;
            for (auto* a : compilation_.getAttributes(expr)) all.push_back(a);
            // The attribute keeps a pointer to its value, so both live in this object.
            auto& value = values_.emplace_back(std::string(toString(expr.conversionKind)));
            auto& marker = symbols_.emplace_back(kConversionMarker,
                                                 slang::SourceLocation::NoLocation, value);
            all.push_back(&marker);
            store_.push_back(std::move(all));
            compilation_.setAttributes(expr, std::span<const slang::ast::AttributeSymbol* const>(
                                                 store_.back()));
        }
        visitDefault(expr);
    }

    // The serializer writes the node that an invalid node wraps; the visitor stops before it. A
    // design without an error can hold one, such as an invalid statement in an `initial`.
    void handle(const slang::ast::InvalidExpression& expr) {
        if (expr.child) expr.child->visit(*this);
    }
    void handle(const slang::ast::InvalidStatement& stmt) {
        if (stmt.child) stmt.child->visit(*this);
    }

    // Every other symbol: descend. Needed: with only the overloads below, the walk reaches no
    // conversion (measured; the cause was not traced).
    template<typename T>
        requires std::is_base_of_v<slang::ast::Symbol, T>
    void handle(const T& symbol) {
        visitDefault(symbol);
        if constexpr (std::is_base_of_v<slang::ast::ValueSymbol, T>) visitType(symbol.getType());
        if constexpr (std::is_same_v<slang::ast::TypeAliasType, T>)
            visitType(symbol.targetType.getType());
    }

    // The scope of a struct or union type holds its fields, whose initial values the serializer
    // writes with the type; the visitor does not enter a type.
    void visitType(const slang::ast::Type& type) {
        const slang::ast::Type& canonical = type.getCanonicalType();
        if (!types_.insert(&canonical).second) return;
        switch (canonical.kind) {
        case slang::ast::SymbolKind::PackedStructType:
        case slang::ast::SymbolKind::UnpackedStructType:
        case slang::ast::SymbolKind::PackedUnionType:
        case slang::ast::SymbolKind::UnpackedUnionType:
            canonical.visit(*this);
            break;
        default:
            if (auto* element = canonical.getArrayElementType()) visitType(*element);
        }
    }

    // The values of an enum are visible as members of the scope of the enum (a transparent
    // member), and the serializer writes them with the enum; the visitor stops at the wrapper.
    void handle(const slang::ast::TransparentMemberSymbol& member) {
        if (auto* value = member.wrapped.as_if<slang::ast::EnumValueSymbol>())
            if (seen_.insert(value).second)
                if (auto* init = value->getInitializer()) init->visit(*this);
    }

    // The condition and the case items of a generate block are members that the visitor does
    // not follow either.
    void handle(const slang::ast::GenerateBlockSymbol& block) {
        visitDefault(block);
        if (auto* cond = block.getConditionExpression()) cond->visit(*this);
        for (auto* expr : block.caseItemExpressions)
            if (expr) expr->visit(*this);
    }

    // The expressions of a generate loop are members that the visitor does not follow.
    void handle(const slang::ast::GenerateBlockArraySymbol& array) {
        visitDefault(array);
        for (auto* expr : {array.initialExpression, array.stopExpression, array.iterExpression})
            if (expr) expr->visit(*this);
    }

private:
    slang::ast::Compilation& compilation_;
    std::deque<std::vector<const slang::ast::AttributeSymbol*>>& store_;
    std::deque<slang::ConstantValue> values_;
    std::deque<slang::ast::AttributeSymbol> symbols_;
    std::unordered_set<const void*> seen_;
    std::unordered_set<const void*> types_;
};

// A stream buffer on the raw text of the serializer (before AddrBuf: it still holds the object
// addresses) that adds what the serializer leaves out, line by line (the text is pretty printed:
// one member or bracket to a line, two spaces a level):
//
// - `isSigned` on every integral type node that has none: predefined integer types (`int` and
//   `int unsigned` print alike), packed arrays, packed structs and unions, enums and type
//   aliases. A scalar type has it. The value is `Type::isSigned` of the object at `addr`.
// - `conversionKind` on every conversion expression. In the first pass (`collect` false) a
//   placeholder line follows the `kind` of the conversion (see kSlotKey); in the second pass
//   (`collect` true) the output is thrown away and the buffer collects, for each conversion in
//   the order of the text, the kind from the marker attribute of ConversionMarker.
//
// `lines()` has the source line of the start of each conversion, `kinds()` the kinds found.
class ConvBuf : public std::streambuf {
public:
    ConvBuf(std::ostream& sink, bool collect) : sink_(sink), collect_(collect) {}

    void finish() {
        if (!line_.empty()) lineDone();
        line_.clear();
    }
    const std::vector<std::string>& lines() const { return lines_; }
    const std::vector<std::string>& kinds() const { return kinds_; }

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
    void put(char c) {
        if (c != '\n') {
            line_ += c;
            return;
        }
        lineDone();
        line_.clear();
    }

    void emit(const std::string& line) {
        sink_.write(line.data(), static_cast<std::streamsize>(line.size()));
        sink_.put('\n');
    }

    static bool startsWith(std::string_view s, std::string_view p) {
        return s.substr(0, p.size()) == p;
    }

    static std::string_view withoutComma(std::string_view s) {
        if (!s.empty() && s.back() == ',') s.remove_suffix(1);
        return s;
    }

    static bool signedKind(std::string_view kind) {
        return kind == "PredefinedIntegerType" || kind == "PackedArrayType" ||
               kind == "PackedStructType" || kind == "PackedUnionType" || kind == "EnumType" ||
               kind == "TypeAlias";
    }

    // The kind of the object whose members stand at this indentation.
    std::string_view kindAt(size_t indent) const {
        return indent < objectKinds_.size() ? std::string_view(objectKinds_[indent])
                                            : std::string_view();
    }

    void lineDone() {
        size_t indent = line_.find_first_not_of(' ');
        if (indent == std::string::npos) {
            emit(line_);
            return;
        }
        std::string_view body = std::string_view(line_).substr(indent);
        if (inAttrs_) {
            attrs_.push_back(line_);
            if (indent == attrIndent_ && body.front() == ']') attributesDone();
            return;
        }
        constexpr std::string_view kindKey = "\"kind\": \"";
        constexpr std::string_view startKey = "\"source_line_start\": ";
        if (startsWith(body, startKey)) startLine_ = std::string(withoutComma(body.substr(startKey.size())));
        constexpr std::string_view fileKey = "\"source_file_start\": ";
        if (startsWith(body, fileKey)) startFile_ = std::string(withoutComma(body.substr(fileKey.size())));
        bool conversion = false;
        if (startsWith(body, "\"name\": \"")) {
            if (objectNames_.size() <= indent) objectNames_.resize(indent + 1);
            objectNames_[indent] = std::string(withoutComma(body.substr(9)));
        }
        if (startsWith(body, kindKey)) {
            auto value = withoutComma(body.substr(kindKey.size()));
            value.remove_suffix(value.empty() ? 0 : 1); // the closing quote
            if (objectKinds_.size() <= indent) objectKinds_.resize(indent + 1);
            objectKinds_[indent] = std::string(value);
            if (value == "Conversion") {
                conversion = true;
                std::string where;
                for (size_t up = 2; up <= 8 && up <= indent; up += 2)
                    where += " < " + std::string(kindAt(indent - up)) + " " +
                             (indent - up < objectNames_.size() ? objectNames_[indent - up] : "");
                lines_.push_back(startFile_ + ":" + startLine_ + where);
                kinds_.emplace_back();
            }
        } else if (collect_ && body == "\"attributes\": [" && kindAt(indent) == "Conversion") {
            inAttrs_ = true;
            attrIndent_ = indent;
            attrs_.assign(1, line_);
            return;
        } else if (startsWith(body, "\"addr\": ") && signedKind(kindAt(indent))) {
            auto raw = withoutComma(body.substr(8));
            uintptr_t address = 0;
            for (char c : raw) address = address * 10 + static_cast<uintptr_t>(c - '0');
            auto* symbol = reinterpret_cast<const slang::ast::Symbol*>(address);
            if (symbol->isType() && symbol->as<slang::ast::Type>().isIntegral()) {
                bool more = body.back() == ',';
                std::string pad(indent, ' ');
                emit(pad + "\"addr\": " + std::string(raw) + ",");
                emit(pad + "\"isSigned\": " +
                     (symbol->as<slang::ast::Type>().isSigned() ? "true" : "false") +
                     (more ? "," : ""));
                return;
            }
        }
        emit(line_);
        if (conversion && !collect_) {
            std::string number = std::to_string(lines_.size() - 1);
            number.insert(0, 12 - std::min<size_t>(12, number.size()), '0');
            emit(std::string(indent, ' ') + std::string(kSlotKey) + "\"" + number + "\"" +
                 std::string(kSlotWidth - 14, ' ') + ",");
        }
    }

    // `attrs_` holds the whole array: the line that opens it to the line that closes it. The
    // kind of the conversion is the value of the marker element.
    void attributesDone() {
        inAttrs_ = false;
        size_t el = attrIndent_ + 2;
        const std::string name = std::string("\"name\": \"") + kConversionMarker + "\"";
        bool inElement = false, isMarker = false;
        std::string value;
        for (size_t i = 1; i + 1 < attrs_.size(); i++) {
            const std::string& l = attrs_[i];
            size_t ind = l.find_first_not_of(' ');
            std::string_view b = std::string_view(l).substr(ind);
            if (ind == el && b.front() == '{') {
                inElement = true;
                isMarker = false;
                value.clear();
            }
            if (!inElement) continue;
            if (ind == el + 2 && startsWith(b, name)) isMarker = true;
            if (ind == el + 2 && startsWith(b, "\"value\": ")) value = std::string(withoutComma(b.substr(9)));
            if (ind == el && b.front() == '}') {
                inElement = false;
                if (isMarker && !kinds_.empty()) {
                    // The value is a string constant, which slang prints with its own quotes:
                    // `"\"Explicit\""`.
                    if (value.size() > 6 && startsWith(value, "\"\\\"") &&
                        value.compare(value.size() - 3, 3, "\\\"\"") == 0)
                        kinds_.back() = value.substr(3, value.size() - 6);
                }
            }
        }
        attrs_.clear();
    }

    std::ostream& sink_;
    bool collect_;
    std::string line_;
    std::vector<std::string> objectKinds_;
    std::vector<std::string> objectNames_;
    bool inAttrs_ = false;
    size_t attrIndent_ = 0;
    std::vector<std::string> attrs_;
    std::string startLine_;
    std::string startFile_;
    std::vector<std::string> lines_;
    std::vector<std::string> kinds_;
};

// A stream buffer that shortens the pretty printed text of the serializer (after the renumbering
// of AddrBuf, so it sees the numbers) without changing what it says:
//
// - A type is written in full once. slang writes the type of every symbol and expression in
//   full at each use (a scalar, a packed array, a net type). The first use stays; a later use
//   (an object that is the value of a type member and whose `addr` was written before) is a
//   reference: an object with the `name`, `kind`, `source_file`, `source_line`,
//   `source_column` and `addr` of the type and nothing else. The reader finds the type by `addr`,
//   the same way it does for a type written again in full; it takes a repeated `addr` only with
//   the same position, which an anonymous struct or union and a user net type have.
// - The indentation is left out; the text keeps a line for each member and bracket.
// - The end file of a source range (`source_file_end`) is left out when it is the start file
//   (`source_file_start`), which it is but for a range that crosses files. Lines and columns,
//   and every other member, stay.
//
// It reads the text by lines. This is sound for the writer of slang: pretty printing puts every
// member and every bracket on a line of its own and indents by depth (two spaces); a string
// never holds a raw line break; a line that ends in `{` opens an object.
class SlimBuf : public std::streambuf {
public:
    // `base` is the position of `sink` where this buffer starts to write.
    SlimBuf(std::ostream& sink, int64_t base) : sink_(sink), pos_(base) {}

    // The position in `sink` of the slot of each conversion (kSlotKey), -1 for a conversion
    // that was cut out with a type written before.
    const std::vector<int64_t>& slots() const { return slots_; }

    // Flushes a last line that has no line break.
    void finish() {
        if (!line_.empty()) lineDone();
        line_.clear();
    }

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
    enum class Mode { Pass, Head, Skip };

    // The members whose value is a type (see kLinkMembers: where the serializer passes a type
    // to `write`).
    static bool isTypeMember(std::string_view key) {
        static constexpr std::string_view keys[] = {"type",      "baseType",   "elementType",
                                                    "indexType", "returnType", "targetType",
                                                    "target",    "netType"};
        for (auto k : keys)
            if (key == k) return true;
        return false;
    }

    void put(char c) {
        if (c != '\n') {
            line_ += c;
            return;
        }
        lineDone();
        line_.clear();
    }

    // Writes a line without its indentation: the depth of a design is large, and the spaces were
    // two thirds of the text. A line stays one member or bracket.
    void emit(const std::string& line) {
        size_t from = line.find_first_not_of(' ');
        if (from == std::string::npos) from = line.size();
        std::string_view text = std::string_view(line).substr(from);
        if (startsWith(text, kSlotKey) && text.size() == kSlotKey.size() + kSlotWidth + 1) {
            size_t index = 0;
            for (char c : text.substr(kSlotKey.size() + 1, 12)) index = index * 10 + static_cast<size_t>(c - '0');
            if (slots_.size() <= index) slots_.resize(index + 1, -1);
            slots_[index] = pos_ + static_cast<int64_t>(kSlotKey.size());
        }
        sink_.write(text.data(), static_cast<std::streamsize>(text.size()));
        sink_.put('\n');
        pos_ += static_cast<int64_t>(text.size()) + 1;
    }

    static bool startsWith(std::string_view s, std::string_view p) {
        return s.substr(0, p.size()) == p;
    }

    static std::string_view withoutComma(std::string_view s) {
        if (!s.empty() && s.back() == ',') s.remove_suffix(1);
        return s;
    }

    // True for the line to leave out: `"source_file_end": "<f>"` right after the same start file.
    bool dropped(std::string_view body) {
        constexpr std::string_view start = "\"source_file_start\": ";
        constexpr std::string_view end = "\"source_file_end\": ";
        if (startsWith(body, start)) {
            startFile_ = std::string(withoutComma(body.substr(start.size())));
            return false;
        }
        if (startsWith(body, end)) {
            bool same = !startFile_.empty() && withoutComma(body.substr(end.size())) == startFile_;
            startFile_.clear();
            return same;
        }
        return false;
    }

    // The number of an `"addr": <n>` line, or empty.
    static std::string addrOf(std::string_view body) {
        constexpr std::string_view addr = "\"addr\": ";
        if (!startsWith(body, addr)) return {};
        return std::string(withoutComma(body.substr(addr.size())));
    }

    // The key of a line that opens an object as the value of a member: `"key": {`.
    static std::string_view openKey(std::string_view body) {
        if (body.size() < 6 || body.front() != '"' || body.back() != '{') return {};
        auto close = body.find("\": {");
        if (close == std::string_view::npos || close + 4 != body.size()) return {};
        return body.substr(1, close - 1);
    }

    void lineDone() {
        size_t indent = line_.find_first_not_of(' ');
        if (indent == std::string::npos) {
            emit(line_);
            return;
        }
        std::string_view body = std::string_view(line_).substr(indent);
        switch (mode_) {
        case Mode::Skip:
            if (indent == indent_ && body.front() == '}') {
                stub(line_);
                mode_ = Mode::Pass;
            }
            return;
        case Mode::Head:
            if (indent == indent_ + 2 && body.front() == '"') {
                if (dropped(body)) return;
                std::string num = addrOf(body);
                if (num.empty()) {
                    head_.push_back(line_);
                    return;
                }
                if (written_.count(num)) {
                    addrLine_ = line_;
                    mode_ = Mode::Skip;
                    return;
                }
                written_.insert(num);
                flushHead();
                emit(line_);
                mode_ = Mode::Pass;
                return;
            }
            // An object without an `addr` before its first nested member or its end.
            flushHead();
            mode_ = Mode::Pass;
            break;
        case Mode::Pass:
            break;
        }
        if (dropped(body)) return;
        if (auto num = addrOf(body); !num.empty()) written_.insert(num);
        if (isTypeMember(openKey(body))) {
            mode_ = Mode::Head;
            indent_ = indent;
            open_ = line_;
            head_.clear();
            return;
        }
        emit(line_);
    }

    void flushHead() {
        emit(open_);
        for (auto& l : head_) emit(l);
        head_.clear();
    }

    // The reference that stands for a type written before: its name, kind, source position
    // (`source_file`, `source_line`, `source_column`, which an anonymous type and a user net type
    // have; the reader takes a repeated `addr` only with the same position) and addr. `close` is
    // the line that ends the object it replaces.
    void stub(const std::string& close) {
        emit(open_);
        for (auto& l : head_) {
            std::string_view member = std::string_view(l).substr(indent_ + 2);
            if (startsWith(member, "\"name\": ") || startsWith(member, "\"kind\": ") ||
                startsWith(member, "\"source_file\": ") || startsWith(member, "\"source_line\": ") ||
                startsWith(member, "\"source_column\": "))
                emit(std::string(withoutComma(l)) + ",");
        }
        emit(std::string(withoutComma(addrLine_)));
        emit(close);
        head_.clear();
    }

    std::ostream& sink_;
    int64_t pos_;
    std::vector<int64_t> slots_;
    std::string line_;
    Mode mode_ = Mode::Pass;
    size_t indent_ = 0;
    std::string open_;
    std::string addrLine_;
    std::vector<std::string> head_;
    std::string startFile_;
    std::unordered_set<std::string> written_;
};

// A stream buffer that discards what is written to it.
class NullBuf : public std::streambuf {
protected:
    std::streamsize xsputn(const char*, std::streamsize n) override { return n; }
    int_type overflow(int_type c) override { return traits_type::not_eof(c); }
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

bool writeAstJson(slang::ast::Compilation& compilation, std::ostream& out, std::string& problem) {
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

    // First pass: the text of the output. serializer -> ConvBuf (adds members, sees the
    // addresses) -> AddrBuf (renumbers) -> SlimBuf (writes a type once) -> out. The kind of a
    // conversion is a slot that the second pass fills.
    out.flush();
    const int64_t base = static_cast<int64_t>(out.tellp());
    if (base < 0) {
        problem = "the output cannot be positioned";
        return false;
    }
    std::vector<std::string> conversionLines;
    std::vector<int64_t> slots;
    bool nested = false;
    {
        SlimBuf slim(out, base);
        std::ostream slimmed(&slim);
        AddrBuf renumber(slimmed);
        std::ostream numbered(&renumber);
        ConvBuf add(numbered, false);
        std::ostream added(&add);
        serializeTo(compilation, definitions, added);
        add.finish();
        slim.finish();
        nested = renumber.nested();
        conversionLines = add.lines();
        slots = slim.slots();
    }
    if (nested) {
        problem = "a type name with parameters holds an object address that is not renumbered";
        return false;
    }

    // Second pass: every conversion gets a marker attribute that holds its kind, and the design
    // is serialized again into nothing, only to read the kinds in the order of the text. This
    // pass changes what slang has computed (see ConversionMarker), so it comes after the first.
    std::deque<std::vector<const slang::ast::AttributeSymbol*>> markers;
    ConversionMarker marker(compilation, markers);
    compilation.getRoot().visit(marker);
    for (auto* def : definitions) def->visit(marker);
    NullBuf nothing;
    std::ostream discard(&nothing);
    ConvBuf collect(discard, true);
    {
        std::ostream collected(&collect);
        serializeTo(compilation, definitions, collected);
    }
    collect.finish();
    if (collect.lines() != conversionLines) {
        problem = "the second pass over the design found other conversions than the first (" +
                  std::to_string(collect.lines().size()) + " and " +
                  std::to_string(conversionLines.size()) + ")";
        return false;
    }
    std::string missing;
    for (size_t i = 0; i < collect.kinds().size(); i++)
        if (collect.kinds()[i].empty()) missing += (missing.empty() ? "" : ", ") + conversionLines[i];
    if (!missing.empty()) {
        problem = "conversion expressions were serialized without their conversion kind (" +
                  std::to_string(marker.marked()) + " marked, " +
                  std::to_string(conversionLines.size()) + " serialized; at source lines " + missing + ")";
        return false;
    }

    // The kinds go over the slots.
    out.flush();
    const auto end = out.tellp();
    slots.resize(conversionLines.size(), -1);
    for (size_t i = 0; i < slots.size(); i++) {
        if (slots[i] < 0) continue;
        std::string slot = "\"" + collect.kinds()[i] + "\"";
        if (slot.size() > kSlotWidth) {
            problem = "a conversion kind is longer than its slot";
            return false;
        }
        slot.resize(kSlotWidth, ' ');
        out.seekp(slots[i]);
        out.write(slot.data(), static_cast<std::streamsize>(slot.size()));
    }
    out.seekp(end);
    if (!out) {
        problem = "the conversion kinds cannot be written into the output";
        return false;
    }
    return true;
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
                       d.code == diag::Redefinition || d.code == diag::RedefinitionDifferentType ||
                       d.code == diag::RangeSelectReversed;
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
