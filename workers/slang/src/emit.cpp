// The emitter: walks the elaborated slang design and writes the slang exchange, version 1.
//
// Rules (see `crates/sc-frontend/src/exchange/format.md` for the format):
//  - modules are the distinct (definition, parameter values) pairs, in post-order of the
//    instance tree from the tops, so callees come before callers; a type parameter counts by its
//    canonical type, never by the name of a typedef (two typedefs can share a name);
//  - expressions and statements are numbered in post-order, one fresh node per use;
//  - packed types collapse to `bits`;
//  - a constant that slang can evaluate is sent as `const`;
//  - a construct outside the schema becomes a construct record and, where a node is needed,
//    an `unsupported` node; its subtree is not sent;
//  - nothing depends on the order of the files of the request, on pointers or on time.

#include "emit.h"

#include <algorithm>
#include <cstdint>
#include <functional>
#include <set>
#include <type_traits>
#include <tuple>
#include <iostream>
#include <map>
#include <optional>
#include <span>
#include <stdexcept>
#include <unordered_map>
#include <unordered_set>

#include "json.h"
#include "slang/ast/ASTContext.h"
#include "slang/ast/ASTVisitor.h"
#include "slang/ast/EvalContext.h"
#include "slang/ast/Expression.h"
#include "slang/ast/Statement.h"
#include "slang/ast/SystemSubroutine.h"
#include "slang/ast/TimingControl.h"
#include "slang/ast/expressions/AssignmentExpressions.h"
#include "slang/ast/expressions/CallExpression.h"
#include "slang/ast/expressions/ConversionExpression.h"
#include "slang/ast/expressions/LiteralExpressions.h"
#include "slang/ast/expressions/MiscExpressions.h"
#include "slang/ast/expressions/OperatorExpressions.h"
#include "slang/ast/expressions/SelectExpressions.h"
#include "slang/ast/statements/ConditionalStatements.h"
#include "slang/ast/statements/LoopStatements.h"
#include "slang/ast/statements/MiscStatements.h"
#include "slang/ast/symbols/BlockSymbols.h"
#include "slang/ast/symbols/CompilationUnitSymbols.h"
#include "slang/ast/symbols/InstanceSymbols.h"
#include "slang/ast/symbols/MemberSymbols.h"
#include "slang/ast/symbols/ParameterSymbols.h"
#include "slang/ast/symbols/PortSymbols.h"
#include "slang/ast/symbols/SubroutineSymbols.h"
#include "slang/ast/symbols/VariableSymbols.h"
#include "slang/ast/types/AllTypes.h"
#include "slang/ast/types/NetType.h"
#include "slang/ast/types/TypePrinter.h"
#include "slang/diagnostics/DiagnosticEngine.h"
#include "slang/driver/CompatSettings.h"
#include "slang/diagnostics/Diagnostics.h"
#include "slang/diagnostics/ExpressionsDiags.h"
#include "slang/diagnostics/LookupDiags.h"
#include "slang/diagnostics/PreprocessorDiags.h"
#include "slang/parsing/KnownSystemName.h"
#include "slang/syntax/AllSyntax.h"

namespace sc {

using namespace slang;
using namespace slang::ast;

// ---------------------------------------------------------------------------------------
// The classification of slang kinds, generated from `kinds.tsv`.

namespace {

struct KindRow {
    const char* en;
    const char* kind;
    const char* context;
    const char* name;
    bool yes;
};

constexpr KindRow kKinds[] = {
#include "kinds.inc"
};

const KindRow* findKind(std::string_view en, std::string_view kind) {
    for (const auto& r : kKinds)
        if (en == r.en && kind == r.kind) return &r;
    return nullptr;
}

[[noreturn]] void missingKind(std::string_view en, std::string_view kind) {
    throw std::logic_error("kinds.tsv has no row for " + std::string(en) + " " + std::string(kind));
}

// String-only logic (IEEE 1800-2023 6.16): a variable whose whole type is `string`, and the
// statements that only write it. No string reaches the Word IR, so such a variable, an
// assignment to it and a `$sformat`-style call that formats into it are records that the
// frontend drops with a note, while a read of the variable in an operand is an unsupported
// node, which is an error. Dropping is sound only when the dropped code has no side effect
// on anything else, so a call of a user subroutine, an assignment or an increment inside
// the dropped code keeps the construct an error.
namespace {
struct ImpureFinder : ASTVisitor<ImpureFinder, VisitFlags::Expressions> {
    bool impure = false;
    // Only these system functions and string methods leave their arguments alone. Any other
    // system call is impure: `$random(seed)` and `$dist_*(seed, ...)` write their seed, and a
    // name that is not listed is not known to be free of effects.
    static bool pureSystem(std::string_view name) {
        static const std::set<std::string_view> pure = {
            "$sformatf", "$psprintf", "$bits", "$clog2", "$signed", "$unsigned", "$countones",
            "$onehot", "$onehot0", "$isunknown", "$typename", "$size", "$left", "$right", "$low",
            "$high", "$increment", "$dimensions", "$unpacked_dimensions",
            // String methods that return a value and do not change the string.
            "len", "getc", "toupper", "tolower", "compare", "icompare", "substr", "atoi",
            "atohex", "atooct", "atobin", "atoreal"};
        return pure.count(name) > 0;
    }
    void handle(const CallExpression& c) {
        if (c.isSystemCall() && pureSystem(c.getSubroutineName())) visitDefault(c);
        else impure = true;
    }
    void handle(const AssignmentExpression&) { impure = true; }
    void handle(const UnaryExpression& u) {
        switch (u.op) {
        case UnaryOperator::Preincrement:
        case UnaryOperator::Predecrement:
        case UnaryOperator::Postincrement:
        case UnaryOperator::Postdecrement: impure = true; break;
        default: visitDefault(u); break;
        }
    }
};
} // namespace

static bool sideEffectFree(const Expression& e) {
    ImpureFinder f;
    e.visit(f);
    return !f.impure;
}

static bool isStringVar(const Symbol& s) {
    if (s.kind != SymbolKind::Variable) return false;
    auto& v = s.as<VariableSymbol>();
    if (v.getFirstPortBackref()) return false;
    if (!v.getType().getCanonicalType().isString()) return false;
    auto* init = v.getInitializer();
    return !init || sideEffectFree(*init);
}

// The string variable that `e` names, else null.
static const Symbol* stringVarOf(const Expression& e) {
    // The output argument of a system task is bound as an assignment with no right side.
    if (e.kind == ExpressionKind::Assignment && e.as<AssignmentExpression>().isLValueArg())
        return stringVarOf(e.as<AssignmentExpression>().left());
    if (e.kind != ExpressionKind::NamedValue) return nullptr;
    auto& s = e.as<NamedValueExpression>().symbol;
    return isStringVar(s) ? &s : nullptr;
}

// ---------------------------------------------------------------------------------------
// The kinds that the worker lists. Every value of each slang enum, every built-in system
// subroutine name and the worker's own attributes.

const char* const kAttributes[] = {
    "charge:large",
    "charge:medium",
    "charge:small",
    "delay:assignment",
    "delay:net",
    "drive0:highz",
    "drive0:pull",
    "drive0:strong",
    "drive0:supply",
    "drive0:weak",
    "drive1:highz",
    "drive1:pull",
    "drive1:strong",
    "drive1:supply",
    "drive1:weak",
    "event:iff",
    "intra:delay",
    "intra:event",
    "intra:repeat",
    "array:indexed slice",
    "block:fork",
    "cast:unpacked",
    "concat:unpacked",
    "event:inside body",
    "increment:value",
    "inside:tolerance",
    "port:multi",
    "port:no symbol",
    "stream:narrow",
    "stream:select",
    "stream:unpacked",
    "stream:with",
    "string:assignment",
    "string:formatting",
    "pattern:if",
    "net:interconnect",
    "net:nettype",
    "net:supply0",
    "net:supply1",
    "net:tri",
    "net:tri0",
    "net:tri1",
    "net:triand",
    "net:trior",
    "net:trireg",
    "net:uwire",
    "net:wand",
    "net:wire",
    "net:wor",
    "type:associative array",
    "type:chandle",
    "type:class",
    "type:covergroup",
    "type:dpi open array",
    "type:dynamic array",
    "type:error",
    "type:event",
    "type:null",
    "type:property",
    "type:queue",
    "type:real",
    "type:real in aggregate",
    "type:struct initial value",
    "type:realtime",
    "type:sequence",
    "type:shortreal",
    "type:string",
    "type:string variable",
    "type:tagged union",
    "type:typeref",
    "type:unbounded",
    "type:unpacked union",
    "type:untyped",
    "type:virtual interface",
    "type:void",
};

template <typename Traits>
void listEnum(std::vector<std::string>& out, const char* name) {
    for (auto v : Traits::values) out.push_back(std::string(name) + "\t" + std::string(toString(v)));
}

} // namespace

void listKinds(std::ostream& out) {
    std::vector<std::string> lines;
    listEnum<ExpressionKind_traits>(lines, "ExpressionKind");
    listEnum<UnaryOperator_traits>(lines, "UnaryOperator");
    listEnum<BinaryOperator_traits>(lines, "BinaryOperator");
    listEnum<StatementKind_traits>(lines, "StatementKind");
    listEnum<ProceduralBlockKind_traits>(lines, "ProceduralBlockKind");
    listEnum<TimingControlKind_traits>(lines, "TimingControlKind");
    listEnum<SymbolKind_traits>(lines, "SymbolKind");
    {
        // Every built-in system subroutine: the known system names that the compilation has a
        // subroutine for.
        Compilation c;
        for (auto id : parsing::KnownSystemName_traits::values) {
            if (id == parsing::KnownSystemName::Unknown) continue;
            if (c.getSystemSubroutine(id))
                lines.push_back("SystemSubroutine\t" + std::string(parsing::toString(id)));
        }
    }
    for (const char* a : kAttributes) lines.push_back(std::string("attribute\t") + a);
    std::sort(lines.begin(), lines.end());
    lines.erase(std::unique(lines.begin(), lines.end()), lines.end());
    for (auto& l : lines) out << l << "\n";
}

// ---------------------------------------------------------------------------------------

namespace {

struct Sp {
    uint32_t file = 0, start = 0, end = 0;
};

// An emitted expression: its canonical JSON, its type index and what it is.
struct Node {
    enum Kind { Plain, Unsup } kind = Plain;
    std::string json;
    uint32_t ty = 0;
};

struct VarRec {
    std::string name;
    const char* kind = "variable";
    uint32_t ty = 0;
    std::optional<uint32_t> init;
    Sp span;
    // The declaration carries `(* keep *)`, `(* keep = 1 *)` or `(* keep = "true" *)`.
    bool keep = false;
};

// The state of the module that is being emitted.
struct Mod {
    std::vector<std::string> ports;
    std::vector<VarRec> vars;
    std::vector<Node> exprs;
    std::vector<std::string> stmts;
    std::vector<std::string> assigns;
    std::vector<std::string> procs;
    std::vector<std::string> insts;
    std::vector<std::string> subs;
    std::unordered_map<const Symbol*, uint32_t> varOf;
    // Interface port variables keyed by (interface port of this module, underlying signal),
    // allowing distinct interface ports of a module to connect to the same interface instance.
    std::map<std::pair<const InterfacePortSymbol*, const Symbol*>, uint32_t> ifaceVarOf;
    // The names of the variables that are not local.
    std::unordered_set<std::string> moduleNames;
    // Symbols that the schema cannot hold, and the record of the construct.
    std::unordered_map<const Symbol*, uint32_t> unsupSym;
    std::unordered_map<const SubroutineSymbol*, uint32_t> subOf;
    std::unordered_map<const SubroutineSymbol*, uint32_t> dpiOf;
    // The static variables of each subroutine without an initial value, in registration order.
    std::unordered_map<const Symbol*, std::vector<uint32_t>> staticsOf;
    std::vector<const SubroutineSymbol*> subQueue;
    size_t subDone = 0;
    std::unordered_map<const Expression*, bool> constMemo;
    // The interface ports that are an error, so a name through one is a placeholder and not a
    // second record.
    std::unordered_set<const Symbol*> badIfacePorts;
    // The interface instances inside an interface, which are an error, with the arrays they
    // are elements of.
    std::unordered_set<const Symbol*> badNested;
    // The full name of each interface instance of the module, for the variables whose name is
    // found by their place (static variables of a procedure).
    std::unordered_map<const InstanceBodySymbol*, std::string> ifaceBodyName;
};

// One instance shape: the representative body and its place in the table.
struct ModShape {
    const InstanceBodySymbol* body;
    std::string key;
};

std::string hexOf(const std::vector<bool>& bits) {
    // Lower-case hex without leading zeros; "0" for zero.
    std::string out;
    size_t n = bits.size();
    size_t digits = (n + 3) / 4;
    bool started = false;
    for (size_t d = digits; d-- > 0;) {
        unsigned v = 0;
        for (size_t b = 0; b < 4; b++) {
            size_t i = d * 4 + b;
            if (i < n && bits[i]) v |= 1u << b;
        }
        if (v == 0 && !started) continue;
        started = true;
        out.push_back("0123456789abcdef"[v]);
    }
    if (out.empty()) out = "0";
    return out;
}

const char* unaryName(UnaryOperator op) {
    switch (op) {
    case UnaryOperator::Plus: return "plus";
    case UnaryOperator::Minus: return "neg";
    case UnaryOperator::BitwiseNot: return "not";
    case UnaryOperator::BitwiseAnd: return "and_r";
    case UnaryOperator::BitwiseOr: return "or_r";
    case UnaryOperator::BitwiseXor: return "xor_r";
    case UnaryOperator::BitwiseNand: return "nand_r";
    case UnaryOperator::BitwiseNor: return "nor_r";
    case UnaryOperator::BitwiseXnor: return "xnor_r";
    case UnaryOperator::LogicalNot: return "lnot";
    default: return nullptr;
    }
}

const char* binaryName(BinaryOperator op) {
    switch (op) {
    case BinaryOperator::Add: return "add";
    case BinaryOperator::Subtract: return "sub";
    case BinaryOperator::Multiply: return "mul";
    case BinaryOperator::Divide: return "div";
    case BinaryOperator::Mod: return "mod";
    case BinaryOperator::Power: return "pow";
    case BinaryOperator::BinaryAnd: return "and";
    case BinaryOperator::BinaryOr: return "or";
    case BinaryOperator::BinaryXor: return "xor";
    case BinaryOperator::BinaryXnor: return "xnor";
    case BinaryOperator::Equality: return "eq";
    case BinaryOperator::Inequality: return "ne";
    case BinaryOperator::CaseEquality: return "ceq";
    case BinaryOperator::CaseInequality: return "cne";
    case BinaryOperator::WildcardEquality: return "weq";
    case BinaryOperator::WildcardInequality: return "wne";
    case BinaryOperator::LessThan: return "lt";
    case BinaryOperator::LessThanEqual: return "le";
    case BinaryOperator::GreaterThan: return "gt";
    case BinaryOperator::GreaterThanEqual: return "ge";
    case BinaryOperator::LogicalAnd: return "land";
    case BinaryOperator::LogicalOr: return "lor";
    case BinaryOperator::LogicalImplication: return "limp";
    case BinaryOperator::LogicalEquivalence: return "leqv";
    case BinaryOperator::LogicalShiftLeft: return "shl";
    case BinaryOperator::LogicalShiftRight: return "shr";
    case BinaryOperator::ArithmeticShiftLeft: return "ashl";
    case BinaryOperator::ArithmeticShiftRight: return "ashr";
    }
    return "add";
}

const char* checkName(UniquePriorityCheck c) {
    switch (c) {
    case UniquePriorityCheck::None: return "none";
    case UniquePriorityCheck::Unique: return "unique";
    case UniquePriorityCheck::Unique0: return "unique0";
    case UniquePriorityCheck::Priority: return "priority";
    }
    return "none";
}

const char* dirName(ArgumentDirection d) {
    switch (d) {
    case ArgumentDirection::In: return "in";
    case ArgumentDirection::Out: return "out";
    default: return "in_out";
    }
}

// A bound pair of a value range `[lo:hi]` of `inside` or `case inside`; a bound written `$` is
// absent (IEEE 1800-2023 11.4.13, page 289). A single value of `inside` has two fresh nodes.
struct RangeItem {
    std::optional<uint32_t> lo;
    std::optional<uint32_t> hi;
};

bool isUnbounded(const Expression& e) {
    return e.unwrapImplicitConversions().kind == ExpressionKind::UnboundedLiteral;
}

void putRanges(JsonWriter& w, const std::vector<RangeItem>& items) {
    w.beginArray();
    for (auto& it : items) {
        w.beginObject();
        w.key("lo");
        if (it.lo) w.u64(*it.lo); else w.null();
        w.key("hi");
        if (it.hi) w.u64(*it.hi); else w.null();
        w.endObject();
    }
    w.endArray();
}

// Sets the place of the member or statement that is being sent, for the length of a scope. A
// range without a place (that of an invalid node) keeps the one around it.
class PlaceGuard {
public:
    PlaceGuard(SourceRange& place, SourceRange r) : place_(place), saved_(place) {
        if (r.start().valid()) place_ = r;
    }
    ~PlaceGuard() { place_ = saved_; }
    PlaceGuard(const PlaceGuard&) = delete;
    PlaceGuard& operator=(const PlaceGuard&) = delete;

private:
    SourceRange& place_;
    SourceRange saved_;
};

class Emitter {
public:
    Emitter(Compilation& c, SourceManager& sm, const FileTable& files, std::string_view version,
            uint32_t errorLimit, bool compatVcs, const std::vector<WorkerDiag>& extra,
            const std::vector<SourceLocation>& suppressed) :
        comp_(c), sm_(sm), files_(files), version_(version), errorLimit_(errorLimit), compatVcs_(compatVcs),
        extra_(extra), suppressed_(suppressed) {}

    std::string run();

private:
    // ---- tables and records
    uint32_t addConstruct(std::string_view ctx, std::string_view name, const Sp& sp);
    uint32_t dpiRecord(const SubroutineSymbol& sub, const Sp& sp, bool isExport = false);
    uint32_t useKind(std::string_view en, std::string_view kind, const Sp& sp);
    uint32_t useAttr(std::string_view kind, const Sp& sp) { return useKind("attribute", kind, sp); }
    Sp spanOf(SourceRange r) const;
    Sp spanOfLoc(SourceLocation l) const { return spanOf(SourceRange(l, l)); }
    Sp spanOfSym(const Symbol& s) const;
    static void putSpan(JsonWriter& w, const Sp& s);

    // ---- types
    std::optional<uint32_t> typeOf(const Type& t);
    uint32_t bitsType(uint32_t width, bool isSigned, bool fourState,
                      const std::vector<std::pair<int32_t, int32_t>>& packed = {});
    uint32_t placeholderType() { return bitsType(1, false, false); }
    uint32_t tyOrPlaceholder(const Type& t) { return typeOf(t).value_or(placeholderType()); }
    // The bits of a constant over the storage of its type, as three masks.
    struct FieldBits {
        std::vector<bool> val, x, z;
    };
    bool flattenConst(const ConstantValue& cv, const Type& t, FieldBits& out);
    std::optional<FieldBits> fieldBits(const Expression& init, const Type& t);
    bool hasFieldInit(const Type& t);
    std::optional<uint32_t> typeInit(const Type& t, const Sp& sp);
    std::optional<std::string_view> unmappableAttr(const Type& t);
    std::optional<uint32_t> useTypeAttr(const Type& t, const Sp& sp);
    uint32_t errorPlaceholder(const Expression& e);
    uint32_t bail(const Expression& e, const char* name, const std::string& msg);

    // ---- expressions
    uint32_t push(Node n);
    uint32_t pushConst(const SVInt& v, uint32_t ty, const Sp& sp);
    uint32_t pushUnsup(uint32_t use, uint32_t ty, const Sp& sp);
    uint32_t unsupExpr(const Expression& e, std::string_view en, std::string_view kind,
                       bool byKind = false);
    uint32_t expr(const Expression& e);
    uint32_t exprInner(const Expression& e);
    uint32_t exprRoot(const Expression& e, bool asStatement = false);
    bool constTree(const Expression& e);
    std::optional<SVInt> tryEval(const Expression& e);
    std::optional<int64_t> evalInt(const Expression& e);
    uint32_t emitCall(const CallExpression& c, const Expression& e);
    uint32_t emitAssign(const AssignmentExpression& a, const Expression& e);
    uint32_t emitUnary(const UnaryExpression& u, const Expression& e);
    uint32_t emitSelect(const Expression& e);
    uint32_t emitMember(const MemberAccessExpression& m, const Expression& e);
    uint32_t emitNamed(const ValueExpressionBase& v, const Expression& e);
    std::optional<uint32_t> constTable(const ConstantValue& cv, const Type& t, const Sp& sp);
    uint32_t emitConversion(const ConversionExpression& c, const Expression& e);
    // ---- streaming concatenation (IEEE 1800-2023 11.4.14)
    std::optional<uint32_t> streamBad(const StreamingConcatenationExpression& s, const Sp& sp);
    static bool streamFour(const StreamingConcatenationExpression& s);
    uint32_t streamValue(const StreamingConcatenationExpression& s);
    uint32_t streamTarget(const StreamingConcatenationExpression& s);
    uint32_t emitStreamConv(const ConversionExpression& c, const Expression& e);
    uint32_t exprLhs(const Expression& e);
    uint32_t lvalueArg(const AssignmentExpression& a);
    std::optional<uint32_t> partRun(const Expression& op, uint32_t lo, uint32_t width);
    uint32_t assignRhs(const Expression& left, const Expression& right);
    std::string simpleExpr(const char* tag, const std::function<void(JsonWriter&)>& fields,
                           uint32_t ty, const Sp& sp);

    // ---- statements
    uint32_t pushStmt(std::string json);
    uint32_t stmt(const Statement& s);
    uint32_t unsupStmt(uint32_t use, const Sp& sp);
    uint32_t stmtList(const Statement& body, const Sp& sp);
    uint32_t emitTimed(const TimedStatement& t);
    uint32_t emitCaseStmt(const CaseStatement& c);
    uint32_t intraUse(const TimingControl& t, const Sp& sp);

    // ---- variables, subroutines, modules
    std::optional<uint32_t> varFor(const Symbol& s);
    void registerVarSymbol(const Symbol& s, const std::string& name);
    uint32_t registerVar(const Symbol& s, const std::string& name, bool moduleLevel, bool bindSym = true);
    uint32_t subFor(const SubroutineSymbol& s);
    void drainSubs();
    void emitSubBody(const SubroutineSymbol& s, uint32_t index);
    std::string varName(const Symbol& s) const;
    void netConstructs(const NetSymbol& n, const Sp& sp);

    void collectShapes();
    void walkInstances(const InstanceBodySymbol& body, const std::function<void(const InstanceSymbol&)>& f);
    std::string shapeKey(const InstanceBodySymbol& body);
    void walkMembers(const Scope& scope, const std::string& prefix,
                     const std::function<void(const Symbol&, const std::string&)>& f);
    std::string emitModule(uint32_t index);
    void emitMember(const Symbol& s, const std::string& prefix);
    void emitProc(const ProceduralBlockSymbol& p);
    void emitInstance(const InstanceSymbol& inst, const std::string& prefix);
    void expandArray(const InstanceArraySymbol& a, const std::string& name, const std::string& esc,
                     const std::string& prefix,
                     const std::function<void(const Symbol&, const std::string&)>& f);
    // The name of an element of an instance array, `u[1]`, and the same with the identifier
    // escaped as in the name of a variable.
    std::unordered_map<const Symbol*, std::string> instName_;
    std::unordered_map<const Symbol*, std::string> instEsc_;
    void emitLibraryCell(const UninstantiatedDefSymbol& u, const std::string& prefix);
    // A port of the module as the body lists it: an ordinary port, or an interface port that
    // is flattened into the signals of its modport.
    struct PortEntry {
        const PortSymbol* port = nullptr;
        const InterfacePortSymbol* iface = nullptr;
    };
    std::vector<PortEntry> portEntries(const InstanceBodySymbol& body, const Sp& sp, bool record);
    // One signal of an interface port: its name, its direction at the port and the variable
    // or net of the interface instance that it stands for.
    struct IfaceMember {
        std::string name;
        ArgumentDirection dir;
        const Symbol* sym;
    };
    // The signals of every interface port of a body, in port order. With `inst` the
    // connections are the ones of that instance, else the ones of the body itself.
    std::vector<std::pair<const InterfacePortSymbol*, std::vector<IfaceMember>>> ifacePorts(
        const InstanceBodySymbol& body, const InstanceSymbol* inst, bool record);
    void ifaceLeaves(const Symbol& conn, std::span<const ConstantRange> dims, const std::string& name,
                     std::vector<std::pair<std::string, const InstanceSymbol*>>& out, bool& ok);
    std::string connKey(const Symbol* conn);
    uint32_t refNode(uint32_t var, const Sp& sp);
    void emitInterfaceInstance(const InstanceSymbol& inst);
    struct D {
        int64_t file = -1;
        uint32_t start = 0, end = 0;
        std::string name, msg, sev;
        bool hasSpan = false;
    };
    std::vector<D> diags_;
    void collectDiags();
    // True when slang has reported an error, any error: a mismatch that the worker meets is
    // then slang's to report, and the worker adds nothing.
    bool anyError() const;
    std::set<std::string> nestedReported_;
    void addError(const char* name, std::string msg, const Sp& sp);
    void addWarning(const char* name, std::string msg, const Sp& sp);
    // A part of the design that is left out, or replaced by a placeholder, because slang marks
    // it invalid. `reportLeftOut` makes each one an error when nothing else is.
    void leaveOut(const Expression& e);
    void leaveOut(const Statement& s);
    void leaveOut(SourceRange r);
    void reportLeftOut();
    // The warning `UnknownCondition` for a condition of an `if` that is x or z (IEEE 1800-2023
    // 12.4, 27.5), once for each place and text.
    void warnUnknownConditions(const std::vector<const Expression*>& conds, const char* what,
                               bool generate);
    void warnGenerateConditions(const Scope& scope);
    // The warning `UnknownToTwoState` (IEEE 1800-2023 6.11.2).
    void warnTwoStateValue(const Type& target, const Expression& init, const Scope& scope,
                           const std::string& subject);
    void warnTwoStateScope(const Scope& scope);
    void warnTwoStateConversions(const Expression& e);
    std::set<std::tuple<uint32_t, uint32_t, uint32_t>> twoStateSeen_;
    void warnTwoStateAssign(const AssignmentExpression& a);
    std::optional<SVInt> evalIn(const Scope& scope, const Expression& e);
    bool twoStateUnitsDone_ = false;
    std::string diagsJson();

    Compilation& comp_;
    SourceManager& sm_;
    const FileTable& files_;
    std::string version_;
    uint32_t errorLimit_;
    bool compatVcs_;
    const std::vector<WorkerDiag>& extra_;
    const std::vector<SourceLocation>& suppressed_;
    // The last diagnostic, when slang stopped before it visited the whole design.
    std::optional<D> cut_;
    std::set<std::tuple<uint32_t, uint32_t, uint32_t, std::string>> warned_;
    // The places of `leaveOut` (file, start, end), each once.
    std::set<std::tuple<uint32_t, uint32_t, uint32_t>> leftOut_;
    // The member or statement that is being sent: the place of an invalid node that has none.
    SourceRange place_;

    std::vector<std::string> constructs_;
    std::vector<std::string> types_;
    std::unordered_map<std::string, uint32_t> typeIdx_;
    std::vector<ModShape> shapes_;
    std::map<std::string, uint32_t> shapeIdx_;
    std::vector<uint32_t> tops_;
    Mod m_;
    int poison_ = -1;
    // Set by `exprLhs` for the streaming concatenation that is the target of an assignment.
    bool lhsStream_ = false;
    // The expression that is the whole of a statement; its value is not used.
    const Expression* stmtRoot_ = nullptr;
    std::optional<ASTContext> ctx_;
};

// ---------------------------------------------------------------------------------------
// Tables and records

void Emitter::putSpan(JsonWriter& w, const Sp& s) {
    w.key("span");
    w.beginObject();
    w.key("file");
    w.u64(s.file);
    w.key("start");
    w.u64(s.start);
    w.key("end");
    w.u64(s.end);
    w.endObject();
}

Sp Emitter::spanOf(SourceRange r) const {
    Sp sp;
    if (!r.start().valid()) return sp;
    SourceRange o = sm_.getFullyOriginalRange(r);
    auto it = files_.byBuffer.find(o.start().buffer().getId());
    if (it == files_.byBuffer.end()) return sp;
    sp.file = it->second;
    sp.start = static_cast<uint32_t>(o.start().offset());
    size_t end = o.end().buffer().getId() == o.start().buffer().getId() ? o.end().offset()
                                                                         : o.start().offset();
    sp.end = static_cast<uint32_t>(std::max<size_t>(end, o.start().offset()));
    return sp;
}

Sp Emitter::spanOfSym(const Symbol& s) const {
    if (auto* syn = s.getSyntax()) return spanOf(syn->sourceRange());
    return spanOfLoc(s.location);
}

// The record of a DPI import or export: the row of a function or of a task. One record for
// each subroutine, whether it is declared, called or both.
uint32_t Emitter::dpiRecord(const SubroutineSymbol& sub, const Sp& sp, bool isExport) {
    auto [it, fresh] = m_.dpiOf.emplace(&sub, 0);
    if (!fresh) return it->second;
    bool task = sub.subroutineKind == SubroutineKind::Task;
    const char* name = isExport ? (task ? "export \"DPI-C\" task" : "export \"DPI-C\" function")
                                : (task ? "import \"DPI-C\" task" : "import \"DPI-C\" function");
    it->second = addConstruct("dpi", name, sp);
    return it->second;
}

uint32_t Emitter::addConstruct(std::string_view ctx, std::string_view name, const Sp& sp) {
    JsonWriter w;
    w.beginObject();
    w.key("context");
    w.str(ctx);
    w.key("name");
    w.str(name);
    putSpan(w, sp);
    w.endObject();
    constructs_.push_back(w.take());
    return static_cast<uint32_t>(constructs_.size() - 1);
}

uint32_t Emitter::useKind(std::string_view en, std::string_view kind, const Sp& sp) {
    const KindRow* r = findKind(en, kind);
    if (!r) missingKind(en, kind);
    // A record names a construct that the exchange cannot hold, never a supported one.
    if (r->yes)
        throw std::logic_error("the worker would write a record for the supported construct " +
                               std::string(r->name) + " (" + std::string(en) + " " +
                               std::string(kind) + ")");
    return addConstruct(r->context, r->name, sp);
}

// ---------------------------------------------------------------------------------------
// Types

// The packed dimensions are the declared bounds, outermost first, so that a bit of a variable
// can be named by its declared index (`q[5]` for `logic [11:4] q`). A type with no declared
// range sends none.
uint32_t Emitter::bitsType(uint32_t width, bool isSigned, bool fourState,
                           const std::vector<std::pair<int32_t, int32_t>>& packed) {
    JsonWriter w;
    w.beginObject();
    w.key("k");
    w.str("bits");
    w.key("width");
    w.u64(width);
    w.key("signed");
    w.boolean(isSigned);
    w.key("four_state");
    w.boolean(fourState);
    w.key("packed");
    w.beginArray();
    for (auto& [l, r] : packed) {
        w.beginArray();
        w.i64(l);
        w.i64(r);
        w.endArray();
    }
    w.endArray();
    w.endObject();
    std::string j = w.take();
    auto [it, fresh] = typeIdx_.emplace(j, static_cast<uint32_t>(types_.size()));
    if (fresh) types_.push_back(j);
    return it->second;
}

std::optional<std::string_view> Emitter::unmappableAttr(const Type& t) {
    const Type& c = t.getCanonicalType();
    // The first element or field type that has no place in the schema, as an aggregate holds
    // it: real values get their own row, anything else names itself.
    auto inAggregate = [&](const Type& inner) -> std::optional<std::string_view> {
        auto a = unmappableAttr(inner);
        if (a && (*a == "type:real" || *a == "type:shortreal" || *a == "type:realtime"))
            return "type:real in aggregate";
        return a;
    };
    switch (c.kind) {
    case SymbolKind::FloatingType:
        switch (c.as<FloatingType>().floatKind) {
        case FloatingType::Real: return "type:real";
        case FloatingType::ShortReal: return "type:shortreal";
        case FloatingType::RealTime: return "type:realtime";
        }
        return "type:real";
    case SymbolKind::FixedSizeUnpackedArrayType:
        return inAggregate(c.as<FixedSizeUnpackedArrayType>().elementType);
    case SymbolKind::UnpackedStructType:
        for (auto* f : c.as<UnpackedStructType>().fields)
            if (!typeOf(f->getType())) return inAggregate(f->getType());
        // The types are fine, so a field has an initial value that slang could not evaluate.
        return "type:struct initial value";
    case SymbolKind::DynamicArrayType: return "type:dynamic array";
    case SymbolKind::DPIOpenArrayType: return "type:dpi open array";
    case SymbolKind::AssociativeArrayType: return "type:associative array";
    case SymbolKind::QueueType: return "type:queue";
    case SymbolKind::UnpackedUnionType: return c.isTaggedUnion() ? "type:tagged union" : "type:unpacked union";
    case SymbolKind::ClassType: return "type:class";
    case SymbolKind::CovergroupType: return "type:covergroup";
    case SymbolKind::VoidType: return "type:void";
    case SymbolKind::NullType: return "type:null";
    case SymbolKind::CHandleType: return "type:chandle";
    case SymbolKind::StringType: return "type:string";
    case SymbolKind::EventType: return "type:event";
    case SymbolKind::UnboundedType: return "type:unbounded";
    case SymbolKind::TypeRefType: return "type:typeref";
    case SymbolKind::UntypedType: return "type:untyped";
    case SymbolKind::SequenceType: return "type:sequence";
    case SymbolKind::PropertyType: return "type:property";
    case SymbolKind::VirtualInterfaceType: return "type:virtual interface";
    // slang has reported the error type already.
    case SymbolKind::ErrorType: return std::nullopt;
    default:
        throw std::logic_error("no construct row for the type " + std::string(c.toString()));
    }
}

// Appends the bits of the constant `cv` of type `t`: leaf by leaf, the first leaf (the left
// element of an array, the first field of a struct) in the lowest bits, as lowering stores a
// variable. The depth of the recursion is the nesting of the type.
bool Emitter::flattenConst(const ConstantValue& cv, const Type& t, FieldBits& out) {
    const Type& c = t.getCanonicalType();
    if (c.isIntegral()) {
        if (!cv.isInteger()) return false;
        SVInt v = cv.integer();
        uint32_t w = static_cast<uint32_t>(c.getBitWidth());
        if (v.getBitWidth() != w) v = v.resize(w);
        for (uint32_t i = 0; i < w; i++) {
            logic_t b = v[static_cast<int32_t>(i)];
            out.val.push_back(b.value != logic_t::X_VALUE && b.value != logic_t::Z_VALUE && b.value != 0);
            out.x.push_back(b.value == logic_t::X_VALUE);
            out.z.push_back(b.value == logic_t::Z_VALUE);
        }
        return true;
    }
    if (!cv.isUnpacked()) return false;
    auto els = cv.elements();
    if (c.kind == SymbolKind::FixedSizeUnpackedArrayType) {
        auto& elem = c.as<FixedSizeUnpackedArrayType>().elementType;
        for (auto& e : els)
            if (!flattenConst(e, elem, out)) return false;
        return true;
    }
    if (c.kind == SymbolKind::UnpackedStructType) {
        auto& fs = c.as<UnpackedStructType>().fields;
        if (fs.size() != els.size()) return false;
        for (size_t i = 0; i < fs.size(); i++)
            if (!flattenConst(els[i], fs[i]->getType(), out)) return false;
        return true;
    }
    return false;
}

// The bits of the value of the initial assignment `init` of a member of type `t`, or nothing
// when slang could not evaluate it (it has reported the error).
std::optional<Emitter::FieldBits> Emitter::fieldBits(const Expression& init, const Type& t) {
    EvalContext ec(*ctx_);
    ConstantValue cv = init.getConstant() ? *init.getConstant() : init.eval(ec);
    if (cv.bad()) return std::nullopt;
    FieldBits bits;
    if (!flattenConst(cv, t, bits)) return std::nullopt;
    return bits;
}

// Whether a struct in the type, or in the element type of an array, has a member with an
// initial assignment (IEEE 1800-2023 7.2.2).
bool Emitter::hasFieldInit(const Type& t) {
    const Type& c = t.getCanonicalType();
    if (c.kind == SymbolKind::FixedSizeUnpackedArrayType)
        return hasFieldInit(c.as<FixedSizeUnpackedArrayType>().elementType);
    if (c.kind != SymbolKind::UnpackedStructType) return false;
    for (auto* f : c.as<UnpackedStructType>().fields)
        if (f->getInitializer() || hasFieldInit(f->getType())) return true;
    return false;
}

// The initial value that the declaration of a variable of type `t` without an initial value
// has when the type has member initial assignments (IEEE 1800-2023 7.2.2): the default value
// of the type, a `pattern` of constants. Nothing when the type has none.
std::optional<uint32_t> Emitter::typeInit(const Type& t, const Sp& sp) {
    if (!hasFieldInit(t)) return std::nullopt;
    ConstantValue cv = t.getDefaultValue();
    if (cv.bad()) return std::nullopt;
    return constTable(cv, t, sp);
}

// The record of the type `t`, or nothing when slang has reported the type as an error.
std::optional<uint32_t> Emitter::useTypeAttr(const Type& t, const Sp& sp) {
    auto a = unmappableAttr(t);
    if (!a) return std::nullopt;
    return useAttr(*a, sp);
}

// The stand-in of a node whose type slang reported as an error: constant 0.
uint32_t Emitter::errorPlaceholder(const Expression& e) {
    leaveOut(e);
    return pushConst(SVInt(1, 0, false), bitsType(1, false, false), spanOf(e.sourceRange));
}

// A construct that the worker cannot represent and that has no row: an error diagnostic of
// the worker, and constant 0 in place of the node.
uint32_t Emitter::bail(const Expression& e, const char* name, const std::string& msg) {
    Sp sp = spanOf(e.sourceRange);
    addError(name, msg, sp);
    return pushConst(SVInt(1, 0, false), bitsType(1, false, false), sp);
}

std::optional<uint32_t> Emitter::typeOf(const Type& t) {
    const Type& c = t.getCanonicalType();
    if (c.isIntegral()) {
        uint64_t w = c.getBitWidth();
        if (w == 0 || w > UINT32_MAX) return std::nullopt;
        std::vector<std::pair<int32_t, int32_t>> packed;
        for (const Type* cur = &c; cur->kind == SymbolKind::PackedArrayType;) {
            auto& pa = cur->as<PackedArrayType>();
            packed.emplace_back(pa.range.left, pa.range.right);
            cur = &pa.elementType.getCanonicalType();
        }
        return bitsType(static_cast<uint32_t>(w), c.isSigned(), c.isFourState(), packed);
    }
    if (c.kind == SymbolKind::FixedSizeUnpackedArrayType) {
        auto& a = c.as<FixedSizeUnpackedArrayType>();
        auto elem = typeOf(a.elementType);
        if (!elem) return std::nullopt;
        JsonWriter w;
        w.beginObject();
        w.key("k");
        w.str("array");
        w.key("elem");
        w.u64(*elem);
        w.key("left");
        w.i64(a.range.left);
        w.key("right");
        w.i64(a.range.right);
        w.endObject();
        std::string j = w.take();
        auto [it, fresh] = typeIdx_.emplace(j, static_cast<uint32_t>(types_.size()));
        if (fresh) types_.push_back(j);
        return it->second;
    }
    if (c.kind == SymbolKind::UnpackedStructType) {
        auto& s = c.as<UnpackedStructType>();
        std::vector<std::pair<std::string, uint32_t>> fields;
        if (s.fields.empty()) return std::nullopt;
        std::vector<std::optional<FieldBits>> inits;
        for (auto* f : s.fields) {
            auto ft = typeOf(f->getType());
            if (!ft) return std::nullopt;
            // The initial assignment of a member (IEEE 1800-2023 7.2.2) is carried as the bits
            // of its value. One that slang cannot evaluate to a value of the member type
            // keeps the type outside the schema (the record `struct field initial value`).
            std::optional<FieldBits> bits;
            if (auto* init = f->getInitializer()) {
                bits = fieldBits(*init, f->getType());
                if (!bits) return std::nullopt;
            }
            fields.emplace_back(std::string(f->name), *ft);
            inits.push_back(std::move(bits));
        }
        JsonWriter w;
        w.beginObject();
        w.key("k");
        w.str("struct");
        w.key("fields");
        w.beginArray();
        for (size_t i = 0; i < fields.size(); i++) {
            auto& [n, ty] = fields[i];
            w.beginObject();
            w.key("name");
            w.str(n);
            w.key("ty");
            w.u64(ty);
            w.key("init");
            if (inits[i]) {
                w.beginObject();
                w.key("value");
                w.str(hexOf(inits[i]->val));
                w.key("x");
                w.str(hexOf(inits[i]->x));
                w.key("z");
                w.str(hexOf(inits[i]->z));
                w.endObject();
            } else {
                w.null();
            }
            w.endObject();
        }
        w.endArray();
        w.endObject();
        std::string j = w.take();
        auto [it, fresh] = typeIdx_.emplace(j, static_cast<uint32_t>(types_.size()));
        if (fresh) types_.push_back(j);
        return it->second;
    }
    return std::nullopt;
}

// ---------------------------------------------------------------------------------------
// Expressions

uint32_t Emitter::push(Node n) {
    m_.exprs.push_back(std::move(n));
    return static_cast<uint32_t>(m_.exprs.size() - 1);
}

uint32_t Emitter::pushConst(const SVInt& v, uint32_t ty, const Sp& sp) {
    std::vector<bool> val, x, z;
    uint32_t n = v.getBitWidth();
    val.resize(n);
    x.resize(n);
    z.resize(n);
    for (uint32_t i = 0; i < n; i++) {
        logic_t b = v[static_cast<int32_t>(i)];
        if (b.value == logic_t::X_VALUE) x[i] = true;
        else if (b.value == logic_t::Z_VALUE) z[i] = true;
        else val[i] = b.value != 0;
    }
    JsonWriter w;
    w.beginObject();
    w.key("k");
    w.str("const");
    w.key("value");
    w.str(hexOf(val));
    w.key("x");
    w.str(hexOf(x));
    w.key("z");
    w.str(hexOf(z));
    w.key("ty");
    w.u64(ty);
    putSpan(w, sp);
    w.endObject();
    return push({Node::Plain, w.take(), ty});
}

uint32_t Emitter::pushUnsup(uint32_t use, uint32_t ty, const Sp& sp) {
    JsonWriter w;
    w.beginObject();
    w.key("k");
    w.str("unsupported");
    w.key("use_");
    w.u64(use);
    w.key("ty");
    w.u64(ty);
    putSpan(w, sp);
    w.endObject();
    if (poison_ < 0) poison_ = static_cast<int>(use);
    return push({Node::Unsup, w.take(), ty});
}

uint32_t Emitter::unsupExpr(const Expression& e, std::string_view en, std::string_view kind,
                            bool byKind) {
    Sp sp = spanOf(e.sourceRange);
    // A value of a type outside the schema names that type, unless the kind itself is the
    // construct (a real literal, a string literal).
    if (!byKind && !typeOf(*e.type)) {
        if (e.type->isVoid()) return bail(e, "UnsupportedByWorker", "a void value used as an operand");
        auto use = useTypeAttr(*e.type, sp);
        if (!use) return errorPlaceholder(e);
        return pushUnsup(*use, placeholderType(), sp);
    }
    uint32_t use = useKind(en, kind, sp);
    return pushUnsup(use, tyOrPlaceholder(*e.type), sp);
}

std::string Emitter::simpleExpr(const char* tag, const std::function<void(JsonWriter&)>& fields,
                                uint32_t ty, const Sp& sp) {
    JsonWriter w;
    w.beginObject();
    w.key("k");
    w.str(tag);
    fields(w);
    w.key("ty");
    w.u64(ty);
    putSpan(w, sp);
    w.endObject();
    return w.take();
}

uint32_t Emitter::exprRoot(const Expression& e, bool asStatement) {
    warnTwoStateConversions(e);
    poison_ = -1;
    stmtRoot_ = asStatement ? &e : nullptr;
    uint32_t r = expr(e);
    stmtRoot_ = nullptr;
    poison_ = -1;
    return r;
}

uint32_t Emitter::expr(const Expression& e) {
    size_t mark = m_.exprs.size();
    int saved = poison_;
    poison_ = -1;
    uint32_t r = exprInner(e);
    if (poison_ >= 0 && m_.exprs[r].kind != Node::Unsup) {
        // An operand is not in the schema, so this node is not either. Its operands are
        // dropped with it and it points at the same record.
        int use = poison_;
        m_.exprs.resize(mark);
        r = pushUnsup(static_cast<uint32_t>(use), tyOrPlaceholder(*e.type), spanOf(e.sourceRange));
    }
    // The record of the first unsupported operand stays.
    if (saved >= 0) poison_ = saved;
    return r;
}

bool Emitter::constTree(const Expression& e) {
    auto it = m_.constMemo.find(&e);
    if (it != m_.constMemo.end()) return it->second;
    bool r = false;
    switch (e.kind) {
    case ExpressionKind::IntegerLiteral:
    case ExpressionKind::UnbasedUnsizedIntegerLiteral: r = true; break;
    // A string literal itself has a packed type, the bit value of its characters (IEEE 1800-2023
    // 5.9). A conversion to `string` around it has the type string, which is not integral, so
    // only a literal used as a packed value is a constant.
    case ExpressionKind::StringLiteral: r = e.type->isIntegral(); break;
    case ExpressionKind::NamedValue: {
        auto k = e.as<NamedValueExpression>().symbol.kind;
        r = k == SymbolKind::Parameter || k == SymbolKind::EnumValue;
        break;
    }
    case ExpressionKind::HierarchicalValue:
        // A parameter of an interface, read through a port or an instance of it.
        r = e.as<HierarchicalValueExpression>().symbol.kind == SymbolKind::Parameter;
        break;
    case ExpressionKind::UnaryOp: {
        auto& u = e.as<UnaryExpression>();
        r = unaryName(u.op) && constTree(u.operand());
        break;
    }
    case ExpressionKind::BinaryOp: {
        auto& b = e.as<BinaryExpression>();
        r = constTree(b.left()) && constTree(b.right());
        break;
    }
    case ExpressionKind::ConditionalOp: {
        auto& c = e.as<ConditionalExpression>();
        r = constTree(c.left()) && constTree(c.right());
        for (auto& cond : c.conditions) r = r && !cond.pattern && constTree(*cond.expr);
        break;
    }
    case ExpressionKind::Concatenation: {
        r = true;
        for (auto* o : e.as<ConcatenationExpression>().operands()) r = r && constTree(*o);
        break;
    }
    case ExpressionKind::Replication: {
        auto& rep = e.as<ReplicationExpression>();
        r = constTree(rep.count()) && constTree(rep.concat());
        break;
    }
    case ExpressionKind::Conversion: r = constTree(e.as<ConversionExpression>().operand()); break;
    case ExpressionKind::ElementSelect: {
        auto& s = e.as<ElementSelectExpression>();
        r = constTree(s.value()) && constTree(s.selector());
        break;
    }
    case ExpressionKind::RangeSelect: {
        auto& s = e.as<RangeSelectExpression>();
        r = constTree(s.value()) && constTree(s.left()) && constTree(s.right());
        break;
    }
    case ExpressionKind::MemberAccess: r = constTree(e.as<MemberAccessExpression>().value()); break;
    case ExpressionKind::Call: {
        auto& c = e.as<CallExpression>();
        if (c.thisClass()) break;
        static const std::set<std::string_view> typeOps = {
            "$bits", "$size", "$left", "$right", "$low", "$high",
            "$increment", "$dimensions", "$unpacked_dimensions"};
        r = c.isSystemCall() && typeOps.count(c.getSubroutineName()) > 0;
        if (!r) {
            r = true;
            for (auto* a : c.arguments()) r = r && constTree(*a);
        }
        break;
    }
    default: break;
    }
    m_.constMemo[&e] = r;
    return r;
}

std::optional<SVInt> Emitter::tryEval(const Expression& e) {
    if (!e.type->isIntegral()) return std::nullopt;
    EvalContext ec(*ctx_);
    ConstantValue cv = e.eval(ec);
    if (!cv.isInteger()) return std::nullopt;
    SVInt v = cv.integer();
    uint32_t w = static_cast<uint32_t>(e.type->getBitWidth());
    if (v.getBitWidth() != w) v = v.resize(w);
    return v;
}

std::optional<int64_t> Emitter::evalInt(const Expression& e) {
    EvalContext ec(*ctx_);
    ConstantValue cv = e.eval(ec);
    if (!cv.isInteger() || cv.integer().hasUnknown()) return std::nullopt;
    return cv.integer().as<int64_t>();
}

// The path of a hierarchical reference as slang resolved it: `^.` for each step up, then the
// names of the scopes and the target, with the index of an array element in brackets.
static std::string hierPath(const HierarchicalReference& ref) {
    std::string out;
    for (size_t i = 0; i < ref.upwardCount; i++) out += "^.";
    bool first = true;
    for (auto& el : ref.path) {
        if (auto* idx = std::get_if<int32_t>(&el.selector)) {
            out += "[" + std::to_string(*idx) + "]";
            continue;
        }
        if (auto* range = std::get_if<std::pair<int32_t, int32_t>>(&el.selector)) {
            out += "[" + std::to_string(range->first) + ":" + std::to_string(range->second) + "]";
            continue;
        }
        if (el.symbol->name.empty()) continue;
        if (!first) out += ".";
        first = false;
        out += std::string(el.symbol->name);
    }
    return out;
}

uint32_t Emitter::exprInner(const Expression& e) {
    Sp sp = spanOf(e.sourceRange);
    // A constant that slang can evaluate.
    if (e.kind != ExpressionKind::Assignment && constTree(e)) {
        if (auto v = tryEval(e)) {
            if (auto ty = typeOf(*e.type)) return pushConst(*v, *ty, sp);
        }
    }
    switch (e.kind) {
    case ExpressionKind::Invalid: {
        // A node that slang marks invalid. Constant 0 stands in.
        leaveOut(e);
        return pushConst(SVInt(1, 0, false), bitsType(1, false, false), sp);
    }
    case ExpressionKind::IntegerLiteral:
    case ExpressionKind::UnbasedUnsizedIntegerLiteral:
        return bail(e, "UnsupportedByWorker", "a literal that has no type in the exchange");
    case ExpressionKind::RealLiteral:
    case ExpressionKind::TimeLiteral:
    case ExpressionKind::NullLiteral:
    case ExpressionKind::UnboundedLiteral:
    case ExpressionKind::StringLiteral: return unsupExpr(e, "ExpressionKind", toString(e.kind), true);
    case ExpressionKind::NamedValue: return emitNamed(e.as<NamedValueExpression>(), e);
    case ExpressionKind::HierarchicalValue: {
        // A member of an interface, read through a port or an instance of the interface, is a
        // row of the construct table. Any other hierarchical name is a read into another
        // instance, up or down, and an error of its own.
        auto& hv = e.as<HierarchicalValueExpression>();
        // A label of a generate block, an element of a loop generate and the name of the module
        // itself give a path that stays in this module: the symbol is one of its own, and it
        // reads like a local name (IEEE 1800-2023 23.6).
        if (m_.varOf.count(&hv.symbol)) return emitNamed(hv, e);
        // A signal of an interface, reached through a port or an instance of the interface
        // that this module declares or is connected to, is a variable of this module
        // (`ifacePorts`, `emitModule`). The modport port that a name through a modport finds
        // stands for the signal behind it.
        // A name through an interface port that is an error is a placeholder: the error of the
        // port is the record.
        bool bad = !hv.ref.path.empty() && m_.badIfacePorts.count(hv.ref.path[0].symbol);
        for (auto& el : hv.ref.path) bad = bad || m_.badNested.count(el.symbol);
        if (bad) {
            auto ty = typeOf(*e.type);
            if (!ty) return errorPlaceholder(e);
            return pushConst(SVInt(static_cast<uint32_t>(e.type->getBitWidth()), 0, false), *ty, sp);
        }
        if (!hv.ref.path.empty() && hv.ref.path[0].symbol->kind == SymbolKind::InterfacePort) {
            const auto* ifacePort = &hv.ref.path[0].symbol->as<InterfacePortSymbol>();
            const Symbol* t = &hv.symbol;
            if (t->kind == SymbolKind::ModportPort) t = t->as<ModportPortSymbol>().internalSymbol;
            if (t && t->kind == SymbolKind::Port) t = t->as<PortSymbol>().internalSymbol;
            if (t) {
                auto v = m_.ifaceVarOf.find({ifacePort, t});
                if (v != m_.ifaceVarOf.end()) {
                    if (m_.unsupSym.count(t)) return pushUnsup(m_.unsupSym.at(t), tyOrPlaceholder(*e.type), sp);
                    auto ty = typeOf(*e.type);
                    if (!ty) return unsupExpr(e, "SymbolKind", toString(hv.symbol.kind));
                    return refNode(v->second, sp);
                }
            }
        }
        if (hv.symbol.kind == SymbolKind::ModportPort) {
            if (auto* t = hv.symbol.as<ModportPortSymbol>().internalSymbol) {
                auto v = m_.varOf.find(t);
                if (v != m_.varOf.end()) {
                    if (m_.unsupSym.count(t)) return pushUnsup(m_.unsupSym.at(t), tyOrPlaceholder(*e.type), sp);
                    auto ty = typeOf(*e.type);
                    if (!ty) return unsupExpr(e, "SymbolKind", toString(hv.symbol.kind));
                    return refNode(v->second, sp);
                }
            }
        }
        // What is left is a name through an interface that is not a signal of this module, or a
        // read into another instance. A path through a module instance, or up, is the second.
        bool viaInterface = hv.ref.isViaIfacePort();
        bool intoModule = hv.ref.upwardCount > 0;
        for (auto& el : hv.ref.path) {
            if (el.symbol->kind != SymbolKind::Instance) continue;
            if (el.symbol->as<InstanceSymbol>().isInterface()) viaInterface = true;
            else intoModule = true;
        }
        if (viaInterface && !intoModule) return unsupExpr(e, "ExpressionKind", "HierarchicalValue", true);
        return bail(e, "HierarchicalReference",
                    "hierarchical reference `" + hierPath(hv.ref) +
                        "` in synthesised logic is not supported (it reaches into another instance); connect the signal through a port");
    }
    case ExpressionKind::UnaryOp: return emitUnary(e.as<UnaryExpression>(), e);
    case ExpressionKind::BinaryOp: {
        auto& b = e.as<BinaryExpression>();
        const KindRow* row = findKind("BinaryOperator", toString(b.op));
        if (!row) missingKind("BinaryOperator", toString(b.op));
        auto ty = typeOf(*e.type);
        if (!row->yes) {
            uint32_t use = addConstruct(row->context, row->name, sp);
            return pushUnsup(use, tyOrPlaceholder(*e.type), sp);
        }
        if (!ty) return unsupExpr(e, "BinaryOperator", toString(b.op));
        uint32_t a = expr(b.left());
        uint32_t bb = expr(b.right());
        std::string op = binaryName(b.op);
        return push({Node::Plain,
                     simpleExpr("binary", [&](JsonWriter& w) {
                         w.key("op");
                         w.str(op);
                         w.key("a");
                         w.u64(a);
                         w.key("b");
                         w.u64(bb);
                     }, *ty, sp),
                     *ty});
    }
    case ExpressionKind::ConditionalOp: {
        auto& c = e.as<ConditionalExpression>();
        auto ty = typeOf(*e.type);
        for (auto& cond : c.conditions)
            if (cond.pattern) return unsupExpr(e, "ExpressionKind", "TaggedUnion");
        if (!ty) return unsupExpr(e, "ExpressionKind", "ConditionalOp");
        // `a &&& b` conditions join as a logical and, one fresh node per use.
        uint32_t cnd = expr(*c.conditions[0].expr);
        uint32_t one = bitsType(1, false, false);
        for (size_t i = 1; i < c.conditions.size(); i++) {
            uint32_t rhs = expr(*c.conditions[i].expr);
            uint32_t prev = cnd;
            cnd = push({Node::Plain,
                        simpleExpr("binary", [&](JsonWriter& w) {
                            w.key("op");
                            w.str("land");
                            w.key("a");
                            w.u64(prev);
                            w.key("b");
                            w.u64(rhs);
                        }, one, sp),
                        one});
        }
        uint32_t a = expr(c.left());
        uint32_t b = expr(c.right());
        return push({Node::Plain,
                     simpleExpr("cond", [&](JsonWriter& w) {
                         w.key("c");
                         w.u64(cnd);
                         w.key("a");
                         w.u64(a);
                         w.key("b");
                         w.u64(b);
                     }, *ty, sp),
                     *ty});
    }
    case ExpressionKind::Inside: {
        auto& in = e.as<InsideExpression>();
        auto ty = typeOf(*e.type);
        if (!ty) return unsupExpr(e, "ExpressionKind", "Inside");
        uint32_t a = expr(in.left());
        std::vector<RangeItem> items;
        for (auto* r : in.rangeList()) {
            if (r->kind == ExpressionKind::ValueRange) {
                auto& vr = r->as<ValueRangeExpression>();
                if (vr.rangeKind != ValueRangeKind::Simple)
                    return pushUnsup(useAttr("inside:tolerance", sp), *ty, sp);
                // A bound written `$` is null (IEEE 1800-2023 11.4.13, page 289).
                RangeItem it;
                if (!isUnbounded(vr.left())) it.lo = expr(vr.left());
                if (!isUnbounded(vr.right())) it.hi = expr(vr.right());
                items.push_back(it);
            } else {
                // A single value: the bounds are two fresh nodes.
                RangeItem it;
                it.lo = expr(*r);
                it.hi = expr(*r);
                items.push_back(it);
            }
        }
        return push({Node::Plain,
                     simpleExpr("inside", [&](JsonWriter& w) {
                         w.key("a");
                         w.u64(a);
                         w.key("items");
                         putRanges(w, items);
                     }, *ty, sp),
                     *ty});
    }
    case ExpressionKind::Assignment: return emitAssign(e.as<AssignmentExpression>(), e);
    case ExpressionKind::Concatenation: {
        auto& c = e.as<ConcatenationExpression>();
        auto ty = typeOf(*e.type);
        if (!ty) return unsupExpr(e, "ExpressionKind", "Concatenation");
        // A replication with the count 0 has the size 0 and is ignored (IEEE Std 1800-2023
        // 11.4.12.1, page 287); slang gives it the type void.
        for (auto* o : c.operands())
            if (!o->type->isVoid() && !o->type->isIntegral())
                return pushUnsup(useAttr("concat:unpacked", sp), *ty, sp);
        std::vector<uint32_t> items;
        for (auto* o : c.operands())
            if (!o->type->isVoid()) items.push_back(expr(*o));
        return push({Node::Plain,
                     simpleExpr("concat", [&](JsonWriter& w) {
                         w.key("items");
                         w.beginArray();
                         for (auto i : items) w.u64(i);
                         w.endArray();
                     }, *ty, sp),
                     *ty});
    }
    case ExpressionKind::Replication: {
        auto& r = e.as<ReplicationExpression>();
        auto count = evalInt(r.count());
        auto ty = typeOf(*e.type);
        if (!ty) return unsupExpr(e, "ExpressionKind", "Replication");
        if (!r.concat().type->isIntegral()) return pushUnsup(useAttr("concat:unpacked", sp), *ty, sp);
        if (!count || *count < 0 || *count > UINT32_MAX)
            return bail(e, "UnsupportedByWorker", "the count of a replication is not a constant");
        uint32_t a = expr(r.concat());
        return push({Node::Plain,
                     simpleExpr("repl", [&](JsonWriter& w) {
                         w.key("count");
                         w.u64(static_cast<uint64_t>(*count));
                         w.key("a");
                         w.u64(a);
                     }, *ty, sp),
                     *ty});
    }
    case ExpressionKind::Streaming: {
        // The target of an assignment is read with `exprLhs`; any other streaming concatenation
        // is the packed stream of its operands.
        bool lhs = lhsStream_;
        lhsStream_ = false;
        auto& st = e.as<StreamingConcatenationExpression>();
        return lhs ? streamTarget(st) : streamValue(st);
    }
    case ExpressionKind::ElementSelect:
    case ExpressionKind::RangeSelect: return emitSelect(e);
    case ExpressionKind::MemberAccess: return emitMember(e.as<MemberAccessExpression>(), e);
    case ExpressionKind::Call: return emitCall(e.as<CallExpression>(), e);
    case ExpressionKind::Conversion: return emitConversion(e.as<ConversionExpression>(), e);
    case ExpressionKind::SimpleAssignmentPattern:
    case ExpressionKind::StructuredAssignmentPattern:
    case ExpressionKind::ReplicatedAssignmentPattern: {
        auto ty = typeOf(*e.type);
        if (!ty) return unsupExpr(e, "ExpressionKind", toString(e.kind));
        // Elements in declaration order, as slang resolves them.
        auto& base = static_cast<const AssignmentPatternExpressionBase&>(e);
        std::vector<uint32_t> items;
        if (e.type->isIntegral()) {
            // A pattern of a packed structure or array is the concatenation of its elements,
            // the first one in the most significant bits.
            uint64_t times = 1;
            if (e.kind == ExpressionKind::ReplicatedAssignmentPattern) {
                auto count = evalInt(e.as<ReplicatedAssignmentPatternExpression>().count());
                if (!count || *count < 1)
                    return bail(e, "UnsupportedByWorker", "the count of a replicated pattern is not a constant");
                times = static_cast<uint64_t>(*count);
            }
            // The width of each element is the width of its member. An element that slang marks
            // invalid (it has reported the error) stands in as a zero of that width, so that
            // the items still add up to the width of the pattern and the error of slang is
            // the one that is reported.
            std::vector<uint32_t> widths;
            const Type& ct = e.type->getCanonicalType();
            if (ct.kind == SymbolKind::PackedStructType) {
                for (auto& f : ct.as<PackedStructType>().membersOfType<FieldSymbol>())
                    widths.push_back(static_cast<uint32_t>(f.getType().getBitWidth()));
            } else if (ct.kind == SymbolKind::PackedArrayType) {
                widths.assign(base.elements().size(),
                              static_cast<uint32_t>(ct.as<PackedArrayType>().elementType.getBitWidth()));
            }
            // An invalid element whose member width is unknown (a packed union, or a count that
            // differs) cannot be sized alone: the whole pattern stands in as a zero of the width
            // of its type, which no width check can fault.
            for (size_t k = 0; k < base.elements().size(); k++) {
                if (!base.elements()[k]->bad()) continue;
                leaveOut(*base.elements()[k]);
                if (k >= widths.size() || widths[k] == 0)
                    return pushConst(SVInt(static_cast<bitwidth_t>(e.type->getBitWidth()), 0, false),
                                     *ty, sp);
            }
            for (uint64_t t = 0; t < times; t++) {
                size_t k = 0;
                for (auto* el : base.elements()) {
                    if (el->bad()) {
                        items.push_back(pushConst(SVInt(widths[k], 0, false),
                                                  bitsType(widths[k], false, e.type->isFourState()),
                                                  spanOf(el->sourceRange)));
                    } else {
                        items.push_back(expr(*el));
                    }
                    k++;
                }
            }
            return push({Node::Plain,
                         simpleExpr("concat", [&](JsonWriter& w) {
                             w.key("items");
                             w.beginArray();
                             for (auto i : items) w.u64(i);
                             w.endArray();
                         }, *ty, sp),
                         *ty});
        }
        if (e.kind == ExpressionKind::ReplicatedAssignmentPattern) {
            auto count = evalInt(e.as<ReplicatedAssignmentPatternExpression>().count());
            if (!count || *count < 1)
                return bail(e, "UnsupportedByWorker", "the count of a replicated pattern is not a constant");
            for (int64_t t = 0; t < *count; t++)
                for (auto* el : base.elements()) items.push_back(expr(*el));
        } else {
            for (auto* el : base.elements()) items.push_back(expr(*el));
        }
        return push({Node::Plain,
                     simpleExpr("pattern", [&](JsonWriter& w) {
                         w.key("items");
                         w.beginArray();
                         for (auto i : items) w.u64(i);
                         w.endArray();
                     }, *ty, sp),
                     *ty});
    }
    default: return unsupExpr(e, "ExpressionKind", toString(e.kind), true);
    }
}

std::optional<uint32_t> Emitter::constTable(const ConstantValue& cv, const Type& t, const Sp& sp) {
    // The depth of the recursion is the nesting of the type, not of any expression.
    auto ty = typeOf(t);
    if (!ty) return std::nullopt;
    const Type& c = t.getCanonicalType();
    if (c.isIntegral()) {
        if (!cv.isInteger()) return std::nullopt;
        SVInt v = cv.integer();
        uint32_t w = static_cast<uint32_t>(c.getBitWidth());
        if (v.getBitWidth() != w) v = v.resize(w);
        return pushConst(v, *ty, sp);
    }
    if (!cv.isUnpacked()) return std::nullopt;
    auto els = cv.elements();
    std::vector<const Type*> tys;
    if (c.kind == SymbolKind::FixedSizeUnpackedArrayType) {
        tys.assign(els.size(), &c.as<FixedSizeUnpackedArrayType>().elementType);
    } else if (c.kind == SymbolKind::UnpackedStructType) {
        for (auto* f : c.as<UnpackedStructType>().fields) tys.push_back(&f->getType());
    } else {
        return std::nullopt;
    }
    if (tys.size() != els.size()) return std::nullopt;
    std::vector<uint32_t> items;
    for (size_t i = 0; i < els.size(); i++) {
        auto it = constTable(els[i], *tys[i], sp);
        if (!it) return std::nullopt;
        items.push_back(*it);
    }
    return push({Node::Plain,
                 simpleExpr("pattern", [&](JsonWriter& w) {
                     w.key("items");
                     w.beginArray();
                     for (auto i : items) w.u64(i);
                     w.endArray();
                 }, *ty, sp),
                 *ty});
}

uint32_t Emitter::emitNamed(const ValueExpressionBase& v, const Expression& e) {
    Sp sp = spanOf(e.sourceRange);
    const ValueSymbol& s = v.symbol;
    switch (s.kind) {
    case SymbolKind::Parameter:
    case SymbolKind::EnumValue:
        // A parameter that slang could not fold. A value of a type outside the schema names
        // that type; an unpacked table is the row of its own.
        if (!typeOf(*e.type)) return unsupExpr(e, "SymbolKind", toString(s.kind));
        if (s.kind == SymbolKind::Parameter && !e.type->isIntegral()) {
            // An unpacked parameter (IEEE 1800-2023 6.20.2, page 127) is a constant table: a
            // `pattern` of constants, one item per element or field, nested for an aggregate.
            // Slang folds a read with a constant index, so a table that reaches here is read
            // whole or with a computed index.
            const ConstantValue& cv = s.as<ParameterSymbol>().getValue();
            // A value that slang could not evaluate (a table above `max_constant_size`) has
            // its error in the diagnostics; the node is a placeholder, with no second error.
            if (cv.bad()) return errorPlaceholder(e);
            if (auto r = constTable(cv, *e.type, sp)) return *r;
            return bail(e, "UnsupportedByWorker", "an unpacked parameter whose value slang could not evaluate");
        }
        if (s.kind == SymbolKind::Parameter)
            return bail(e, "UnsupportedByWorker", "a parameter that slang could not evaluate");
        return bail(e, "UnsupportedByWorker", "an enum value that slang could not evaluate");
    case SymbolKind::Specparam: return unsupExpr(e, "SymbolKind", "Specparam", true);
    case SymbolKind::Variable:
    case SymbolKind::Net:
    case SymbolKind::FormalArgument:
    case SymbolKind::Iterator:
    case SymbolKind::Field:
    case SymbolKind::PatternVar: break;
    default: return unsupExpr(e, "SymbolKind", toString(s.kind), true);
    }
    auto var = varFor(s);
    if (!var) {
        // A read of a string variable is a record of its own, at the read.
        uint32_t use = isStringVar(s) ? useAttr("type:string variable", sp) : m_.unsupSym.at(&s);
        return pushUnsup(use, tyOrPlaceholder(*e.type), sp);
    }
    auto ty = typeOf(*e.type);
    if (!ty) return unsupExpr(e, "SymbolKind", toString(s.kind));
    return push({Node::Plain,
                 simpleExpr("ref", [&](JsonWriter& w) {
                     w.key("var");
                     w.u64(*var);
                 }, *ty, sp),
                 *ty});
}

uint32_t Emitter::emitUnary(const UnaryExpression& u, const Expression& e) {
    Sp sp = spanOf(e.sourceRange);
    auto ty = typeOf(*e.type);
    if (const char* name = unaryName(u.op)) {
        if (!ty) return unsupExpr(e, "UnaryOperator", toString(u.op));
        if (!u.operand().type->isIntegral())
            return bail(e, "UnsupportedByWorker", "a unary operator on a value that is not an integer");
        uint32_t a = expr(u.operand());
        return push({Node::Plain,
                     simpleExpr("unary", [&](JsonWriter& w) {
                         w.key("op");
                         w.str(name);
                         w.key("a");
                         w.u64(a);
                     }, *ty, sp),
                     *ty});
    }
    // Increments and decrements: an assignment of operand plus or minus one, as a statement.
    bool inc = u.op == UnaryOperator::Preincrement || u.op == UnaryOperator::Postincrement;
    auto opTy = typeOf(*u.operand().type);
    if (!ty) return unsupExpr(e, "UnaryOperator", toString(u.op));
    if (&e != stmtRoot_) return pushUnsup(useAttr("increment:value", sp), *ty, sp);
    if (!opTy || !u.operand().type->isIntegral())
        return bail(e, "UnsupportedByWorker", "an increment of a value that is not an integer");
    uint32_t lhs = expr(u.operand());
    uint32_t one = pushConst(SVInt(static_cast<bitwidth_t>(u.operand().type->getBitWidth()), 1,
                                   u.operand().type->isSigned()),
                             *opTy, sp);
    return push({Node::Plain,
                 simpleExpr("assign", [&](JsonWriter& w) {
                     w.key("lhs");
                     w.u64(lhs);
                     w.key("rhs");
                     w.u64(one);
                     w.key("nonblocking");
                     w.boolean(false);
                     w.key("op");
                     w.str(inc ? "add" : "sub");
                 }, *ty, sp),
                 *ty});
}

static std::string trimmedText(const Expression& e);

uint32_t Emitter::emitAssign(const AssignmentExpression& a, const Expression& e) {
    Sp sp = spanOf(e.sourceRange);
    if (a.isLValueArg()) return lvalueArg(a);
    warnTwoStateAssign(a);
    if (a.timingControl) {
        const TimingControl& t = *a.timingControl;
        uint32_t use = intraUse(t, spanOf(t.sourceRange));
        if (t.kind != TimingControlKind::Delay && t.kind != TimingControlKind::Delay3 &&
            t.kind != TimingControlKind::OneStepDelay)
            return pushUnsup(use, tyOrPlaceholder(*e.type), sp);
    }
    // A streaming concatenation as the target has no type; the assignment has the width of the
    // stream.
    std::optional<uint32_t> ty;
    if (a.left().kind == ExpressionKind::Streaming) {
        auto& ls = a.left().as<StreamingConcatenationExpression>();
        uint64_t n = ls.getBitstreamWidth();
        ty = bitsType(n >= 1 && n <= UINT32_MAX ? static_cast<uint32_t>(n) : 1, false,
                      streamFour(ls));
    } else {
        ty = typeOf(*e.type);
    }
    if (ty && &e != stmtRoot_) return pushUnsup(useAttr("increment:value", sp), *ty, sp);
    if (!ty) {
        // The sides name the type, or the symbol that has it.
        size_t mark = m_.exprs.size();
        expr(a.left());
        expr(a.right());
        if (poison_ >= 0) {
            // The operands are dropped; the node points at the first record.
            uint32_t use = static_cast<uint32_t>(poison_);
            m_.exprs.resize(mark);
            return pushUnsup(use, placeholderType(), sp);
        }
        m_.exprs.resize(mark);
        return unsupExpr(e, "ExpressionKind", "Assignment");
    }
    uint32_t lhs = exprLhs(a.left());
    const Expression* rhsE = &a.right();
    std::optional<BinaryOperator> op = a.op;
    if (op) {
        // slang builds `lhs op rhs` as the right side; the schema carries the operator and
        // the right operand.
        const Expression* r = rhsE;
        while (r->kind == ExpressionKind::Conversion) r = &r->as<ConversionExpression>().operand();
        if (r->kind == ExpressionKind::BinaryOp) rhsE = &r->as<BinaryExpression>().right();
    }
    uint32_t rhs = assignRhs(a.left(), *rhsE);
    bool nb = a.isNonBlocking();
    const char* opn = op ? binaryName(*op) : nullptr;
    return push({Node::Plain,
                 simpleExpr("assign", [&](JsonWriter& w) {
                     w.key("lhs");
                     w.u64(lhs);
                     w.key("rhs");
                     w.u64(rhs);
                     w.key("nonblocking");
                     w.boolean(nb);
                     w.key("op");
                     if (opn) w.str(opn);
                     else w.null();
                 }, *ty, sp),
                 *ty});
}

uint32_t Emitter::emitConversion(const ConversionExpression& c, const Expression& e) {
    Sp sp = spanOf(e.sourceRange);
    if (c.conversionKind == ConversionKind::StreamingConcat ||
        (c.conversionKind == ConversionKind::BitstreamCast &&
         c.operand().kind == ExpressionKind::Streaming))
        return emitStreamConv(c, e);
    auto ty = typeOf(*e.type);
    auto from = typeOf(*c.operand().type);
    // A value whose type is outside the schema names that type, on either side.
    if (!ty) return unsupExpr(e, "ExpressionKind", "Conversion");
    if (!from) return unsupExpr(c.operand(), "ExpressionKind", "Conversion");
    if (*ty == *from) return expr(c.operand());
    if (!e.type->isIntegral() || !c.operand().type->isIntegral())
        return pushUnsup(useAttr("cast:unpacked", sp), *ty, sp);
    uint32_t a = expr(c.operand());
    auto conv = [&](const char* kind, uint32_t node, uint32_t to) {
        return push({Node::Plain,
                     simpleExpr("conv", [&](JsonWriter& w) {
                         w.key("kind");
                         w.str(kind);
                         w.key("a");
                         w.u64(node);
                     }, to, sp),
                     to});
    };
    const Type& ft = *c.operand().type;
    // A `resize` extends by the sign of its operand, which is the rule of an assignment, a port
    // and a cast (IEEE 1800-2023 11.8.3, 6.24.1). An operand that takes the type of its
    // expression is converted to that type first, so it extends by the sign of the expression
    // (11.8.2, page 303): the change of the sign is a `keep` below the `resize`.
    if (c.conversionKind == ConversionKind::Propagated && e.type->getBitWidth() > ft.getBitWidth() &&
        e.type->isSigned() != ft.isSigned())
        a = conv("keep", a,
                 bitsType(static_cast<uint32_t>(ft.getBitWidth()), e.type->isSigned(),
                          ft.isFourState()));
    return conv(e.type->getBitWidth() != ft.getBitWidth() ? "resize" : "keep", a, *ty);
}

// ---------------------------------------------------------------------------------------
// Streaming concatenation (IEEE 1800-2023 11.4.14, pages 290 to 293)
//
// The generic stream is the `concat` of the operands, the first one in the most significant
// bits (11.4.14.1). `<<` with a slice size below the width reorders it: the blocks are cut from
// the right, the last (left-most) one may be shorter, and they are written in reverse order
// (11.4.14.2); that is the node `reorder`. `>>` and a slice size of at least the width leave the
// stream as it is. The operands must be packed; a `with` clause, an unpacked value and a
// dynamically sized value are records.

// The record of the first form of `s` that has no node, or nothing.
std::optional<uint32_t> Emitter::streamBad(const StreamingConcatenationExpression& s, const Sp& sp) {
    for (auto& st : s.streams()) {
        if (st.withExpr) return useAttr("stream:with", sp);
        const Expression& op = *st.operand;
        if (op.kind == ExpressionKind::Streaming) {
            if (auto r = streamBad(op.as<StreamingConcatenationExpression>(), sp)) return r;
            continue;
        }
        const Type& t = op.type->getCanonicalType();
        if (t.isIntegral()) continue;
        // A queue, a dynamic array, a string or a class names itself; any other value that is
        // not packed is an unpacked array, structure or union.
        if (!typeOf(t)) {
            if (auto u = useTypeAttr(t, sp)) return u;
        }
        return useAttr("stream:unpacked", sp);
    }
    return std::nullopt;
}

// Whether the stream holds any 4-state bit (11.4.14: the result is then a 4-state stream).
bool Emitter::streamFour(const StreamingConcatenationExpression& s) {
    for (auto& st : s.streams()) {
        const Expression& op = *st.operand;
        if (op.kind == ExpressionKind::Streaming) {
            if (streamFour(op.as<StreamingConcatenationExpression>())) return true;
        } else if (op.type->isFourState()) {
            return true;
        }
    }
    return false;
}

// The packed stream of `s`, as a source or as an operand of another stream.
uint32_t Emitter::streamValue(const StreamingConcatenationExpression& s) {
    Sp sp = spanOf(s.sourceRange);
    if (auto use = streamBad(s, sp)) return pushUnsup(*use, placeholderType(), sp);
    uint64_t n = s.getBitstreamWidth();
    if (n == 0 || n > UINT32_MAX) {
        addError("UnsupportedByWorker", "a streaming concatenation of no bits or of too many bits", sp);
        return pushConst(SVInt(1, 0, false), bitsType(1, false, false), sp);
    }
    uint32_t ty = bitsType(static_cast<uint32_t>(n), false, streamFour(s));
    std::vector<uint32_t> items;
    for (auto& st : s.streams()) {
        const Expression& op = *st.operand;
        items.push_back(op.kind == ExpressionKind::Streaming
                            ? streamValue(op.as<StreamingConcatenationExpression>())
                            : expr(op));
    }
    uint32_t cat = push({Node::Plain,
                         simpleExpr("concat", [&](JsonWriter& w) {
                             w.key("items");
                             w.beginArray();
                             for (auto i : items) w.u64(i);
                             w.endArray();
                         }, ty, sp),
                         ty});
    uint64_t block = s.getSliceSize();
    if (block == 0 || block >= n) return cat;
    return push({Node::Plain,
                 simpleExpr("reorder", [&](JsonWriter& w) {
                     w.key("a");
                     w.u64(cat);
                     w.key("block");
                     w.u64(block);
                 }, ty, sp),
                 ty});
}

namespace {

// Where bit `j` (counted from the left) of a generic stream of `n` bits goes in the reordered
// stream, for blocks of `block` bits cut from the right (11.4.14.2).
uint64_t reorderedIndex(uint64_t j, uint64_t n, uint64_t block) {
    if (block == 0 || block >= n) return j;
    uint64_t r = n - 1 - j;
    uint64_t b = r / block;
    uint64_t t = r % block;
    uint64_t last = (n - 1) / block;
    uint64_t size = b == last ? n - last * block : block;
    return b * block + (size - 1 - t);
}

// One operand of a target: the expression and, for each of its bits counted from the left, the
// position in the stream that is unpacked (also counted from the left) that feeds it.
struct StreamLeaf {
    const Expression* e;
    std::vector<uint64_t> from;
};

void collectLeaves(const StreamingConcatenationExpression& s, const std::vector<uint64_t>& out,
                   std::vector<StreamLeaf>& leaves) {
    uint64_t n = out.size();
    uint64_t block = s.getSliceSize();
    uint64_t off = 0;
    for (auto& st : s.streams()) {
        const Expression& op = *st.operand;
        bool nested = op.kind == ExpressionKind::Streaming;
        uint64_t w = nested ? op.as<StreamingConcatenationExpression>().getBitstreamWidth()
                            : op.type->getBitstreamWidth();
        std::vector<uint64_t> from(w);
        for (uint64_t k = 0; k < w; k++) from[k] = out[reorderedIndex(off + k, n, block)];
        if (nested) collectLeaves(op.as<StreamingConcatenationExpression>(), from, leaves);
        else leaves.push_back({&op, std::move(from)});
        off += w;
    }
}

}  // namespace

// The target of an unpack (11.4.14.3): the stream that is unpacked is the reordered stream, so
// the operand bits are written from the positions that `reorderedIndex` gives. The target is
// the concatenation of runs of operand bits, in the order of the unpacked stream: each run is
// the whole operand or a bit range of it, and an operand is written once per run.
uint32_t Emitter::streamTarget(const StreamingConcatenationExpression& s) {
    Sp sp = spanOf(s.sourceRange);
    if (auto use = streamBad(s, sp)) return pushUnsup(*use, placeholderType(), sp);
    uint64_t n = s.getBitstreamWidth();
    if (n == 0 || n > (1u << 22)) {
        addError("UnsupportedByWorker", "a streaming target of no bits or of more than 4194304 bits", sp);
        return pushConst(SVInt(1, 0, false), bitsType(1, false, false), sp);
    }
    std::vector<uint64_t> identity(n);
    for (uint64_t q = 0; q < n; q++) identity[q] = q;
    std::vector<StreamLeaf> leaves;
    collectLeaves(s, identity, leaves);
    // The operand and the bit of it that each position of the unpacked stream feeds.
    std::vector<std::pair<uint32_t, uint32_t>> owner(n);
    for (size_t l = 0; l < leaves.size(); l++)
        for (uint64_t k = 0; k < leaves[l].from.size(); k++)
            owner[leaves[l].from[k]] = {static_cast<uint32_t>(l), static_cast<uint32_t>(k)};
    std::vector<uint32_t> pieces;
    std::map<const Expression*, uint32_t> selUse;
    for (uint64_t q = 0; q < n;) {
        auto [l, k0] = owner[q];
        uint64_t run = 1;
        while (q + run < n && owner[q + run].first == l && owner[q + run].second == k0 + run) run++;
        const Expression& op = *leaves[l].e;
        uint32_t w = static_cast<uint32_t>(leaves[l].from.size());
        bool partSel = run != w && op.kind == ExpressionKind::RangeSelect &&
                       op.as<RangeSelectExpression>().getSelectionKind() != RangeSelectionKind::Simple;
        uint32_t base = partSel ? 0 : expr(op);
        if (run == w) {
            pieces.push_back(base);
        } else {
            // Bit `k` counted from the left is bit `w - 1 - k` of the operand.
            uint32_t width = static_cast<uint32_t>(run);
            uint32_t lo = w - static_cast<uint32_t>(k0 + run);
            uint32_t ty = bitsType(width, false, op.type->isFourState());
            if (partSel) {
                // A part select with a computed start cut in runs: one part select per run,
                // since a bit range of a part select is not lowered.
                if (auto pr = partRun(op, lo, width)) {
                    pieces.push_back(*pr);
                } else {
                    // One record for each select, not for each run.
                    auto it = selUse.find(&op);
                    if (it == selUse.end())
                        it = selUse.emplace(&op, useAttr("stream:select", spanOf(op.sourceRange))).first;
                    pieces.push_back(pushUnsup(it->second, ty, spanOf(op.sourceRange)));
                }
                q += run;
                continue;
            }
            pieces.push_back(push({Node::Plain,
                                   simpleExpr("member", [&](JsonWriter& jw) {
                                       jw.key("base");
                                       jw.u64(base);
                                       jw.key("lo");
                                       jw.u64(lo);
                                       jw.key("width");
                                       jw.u64(width);
                                   }, ty, spanOf(op.sourceRange)),
                                   ty}));
        }
        q += run;
    }
    if (pieces.size() == 1) return pieces[0];
    uint32_t ty = bitsType(static_cast<uint32_t>(n), false, streamFour(s));
    return push({Node::Plain,
                 simpleExpr("concat", [&](JsonWriter& w) {
                     w.key("items");
                     w.beginArray();
                     for (auto i : pieces) w.u64(i);
                     w.endArray();
                 }, ty, sp),
                 ty});
}

// A streaming concatenation that is the source of an assignment or the operand of a cast: the
// stream, widened with zero bits on the right to the width of the target (11.4.14), and
// converted to the type of the target.
uint32_t Emitter::emitStreamConv(const ConversionExpression& c, const Expression& e) {
    Sp sp = spanOf(e.sourceRange);
    auto& s = c.operand().as<StreamingConcatenationExpression>();
    const Type& tt = e.type->getCanonicalType();
    if (!tt.isIntegral()) {
        std::optional<uint32_t> use;
        if (!typeOf(tt)) use = useTypeAttr(tt, sp);
        if (!use && tt.isError()) return errorPlaceholder(e);
        if (!use) use = useAttr("stream:unpacked", sp);
        return pushUnsup(*use, placeholderType(), sp);
    }
    uint32_t sv = streamValue(s);
    if (m_.exprs[sv].kind == Node::Unsup) return sv;
    uint64_t n = s.getBitstreamWidth();
    uint64_t w = tt.getBitWidth();
    if (n > w || w > UINT32_MAX) {
        addError("UnsupportedByWorker", "a stream wider than its target", sp);
        return pushConst(SVInt(1, 0, false), bitsType(1, false, false), sp);
    }
    uint32_t cur = sv;
    uint32_t curTy = m_.exprs[sv].ty;
    if (n < w) {
        uint32_t pad = static_cast<uint32_t>(w - n);
        uint32_t zero = pushConst(SVInt(pad, 0, false), bitsType(pad, false, false), sp);
        curTy = bitsType(static_cast<uint32_t>(w), false, streamFour(s));
        cur = push({Node::Plain,
                    simpleExpr("concat", [&](JsonWriter& jw) {
                        jw.key("items");
                        jw.beginArray();
                        jw.u64(sv);
                        jw.u64(zero);
                        jw.endArray();
                    }, curTy, sp),
                    curTy});
    }
    auto ty = typeOf(*e.type);
    if (!ty) return unsupExpr(e, "ExpressionKind", "Conversion");
    if (*ty == curTy) return cur;
    return push({Node::Plain,
                 simpleExpr("conv", [&](JsonWriter& jw) {
                     jw.key("kind");
                     jw.str("keep");
                     jw.key("a");
                     jw.u64(cur);
                 }, *ty, sp),
                 *ty});
}

// One run of a stream target that is a part select `v[s +: w]` or `v[s -: w]` with a computed
// start: the part select of the `width` bits that are `lo` bits above the lowest bit of the
// window, written as `v[s + delta +: width]` (a bit range of a part select is not lowered).
// Only a vector of single bits with a descending range and a start of at most 62 bits.
std::optional<uint32_t> Emitter::partRun(const Expression& op, uint32_t lo, uint32_t width) {
    auto& s = op.as<RangeSelectExpression>();
    Sp sp = spanOf(op.sourceRange);
    const Type& vt = s.value().type->getCanonicalType();
    if (!vt.isIntegral() || !s.left().type->isIntegral()) return std::nullopt;
    ConstantRange range = vt.getFixedRange();
    const Type* et = vt.getArrayElementType();
    if (range.left < range.right || (et && et->isIntegral() && et->getBitWidth() != 1))
        return std::nullopt;
    auto w = evalInt(s.right());
    uint64_t startW = s.left().type->getBitWidth();
    if (!w || *w < 1 || startW > 62) return std::nullopt;
    bool up = s.getSelectionKind() == RangeSelectionKind::IndexedUp;
    int64_t delta = up ? static_cast<int64_t>(lo) : static_cast<int64_t>(lo) - *w + 1;
    // The sum holds the start and an offset of at most 2^32 in magnitude: 33 bits or the start, and
    // two more for the sign and the carry. At most 64 bits, so the constant fits a uint64_t.
    uint32_t sw = std::max<uint32_t>(static_cast<uint32_t>(startW), 33) + 2;
    uint32_t wide = bitsType(sw, true, s.left().type->isFourState());
    auto ty = typeOf(*op.type);
    if (!ty) return std::nullopt;
    uint32_t base = expr(s.value());
    uint32_t start = expr(s.left());
    uint32_t ext = push({Node::Plain,
                         simpleExpr("conv", [&](JsonWriter& jw) {
                             jw.key("kind");
                             jw.str("resize");
                             jw.key("a");
                             jw.u64(start);
                         }, wide, sp),
                         wide});
    uint64_t mask = sw >= 64 ? ~uint64_t{0} : (uint64_t{1} << sw) - 1;
    uint32_t off = pushConst(SVInt(sw, static_cast<uint64_t>(delta) & mask, true), wide, sp);
    uint32_t sum = push({Node::Plain,
                         simpleExpr("binary", [&](JsonWriter& jw) {
                             jw.key("op");
                             jw.str("add");
                             jw.key("a");
                             jw.u64(ext);
                             jw.key("b");
                             jw.u64(off);
                         }, wide, sp),
                         wide});
    uint32_t pty = bitsType(width, false, op.type->isFourState());
    return push({Node::Plain,
                 simpleExpr("part", [&](JsonWriter& jw) {
                     jw.key("base");
                     jw.u64(base);
                     jw.key("start");
                     jw.u64(sum);
                     jw.key("width");
                     jw.u64(width);
                     jw.key("dir");
                     jw.str("up");
                     jw.key("left");
                     jw.i64(range.left);
                     jw.key("right");
                     jw.i64(range.right);
                     jw.key("elem");
                     jw.u64(1);
                 }, pty, sp),
                 pty});
}

// An output port connection or an output argument whose target is a streaming concatenation:
// the port value (or the value of the argument) is the stream that is unpacked, so the target is
// the unpack of the stream (11.4.14.3). A port wider than the stream would drop its right-most
// bits, which a connection cannot do, so that is a record.
uint32_t Emitter::lvalueArg(const AssignmentExpression& a) {
    if (a.left().kind != ExpressionKind::Streaming) return expr(a.left());
    auto& ls = a.left().as<StreamingConcatenationExpression>();
    Sp sp = spanOf(a.left().sourceRange);
    uint64_t n = ls.getBitstreamWidth();
    const Type& rt = a.right().type->getCanonicalType();
    if (!rt.isIntegral()) {
        std::optional<uint32_t> use;
        if (!typeOf(rt) && !rt.isError()) use = useTypeAttr(rt, sp);
        if (!use) use = useAttr("stream:unpacked", sp);
        return pushUnsup(*use, placeholderType(), sp);
    }
    if (rt.getBitWidth() > n)
        return pushUnsup(useAttr("stream:narrow", sp), placeholderType(), sp);
    return exprLhs(a.left());
}

// The left side of an assignment.
uint32_t Emitter::exprLhs(const Expression& e) {
    lhsStream_ = e.kind == ExpressionKind::Streaming;
    uint32_t r = expr(e);
    lhsStream_ = false;
    return r;
}

// The right side of an assignment. A streaming target unpacks the most significant bits of the
// source that it needs (11.4.14.3): a wider source gives up its right-most bits.
uint32_t Emitter::assignRhs(const Expression& left, const Expression& right) {
    warnTwoStateConversions(right);
    if (left.kind != ExpressionKind::Streaming) return expr(right);
    Sp sp = spanOf(right.sourceRange);
    bool stream = right.kind == ExpressionKind::Streaming;
    if (!stream && !right.type->isIntegral()) {
        const Type& t = right.type->getCanonicalType();
        std::optional<uint32_t> use;
        if (!typeOf(t) && !t.isError()) use = useTypeAttr(t, sp);
        if (!use && t.isError()) return errorPlaceholder(right);
        if (!use) use = useAttr("stream:unpacked", sp);
        return pushUnsup(*use, placeholderType(), sp);
    }
    uint32_t r = expr(right);
    if (m_.exprs[r].kind == Node::Unsup) return r;
    uint64_t n = left.as<StreamingConcatenationExpression>().getBitstreamWidth();
    uint64_t wr = stream ? right.as<StreamingConcatenationExpression>().getBitstreamWidth()
                         : right.type->getBitWidth();
    if (wr == n) return r;
    if (wr < n || wr > UINT32_MAX) {
        addError("UnsupportedByWorker", "a source with fewer bits than the streaming target", sp);
        return r;
    }
    uint32_t width = static_cast<uint32_t>(n);
    uint32_t lo = static_cast<uint32_t>(wr - n);
    bool four = stream ? streamFour(right.as<StreamingConcatenationExpression>())
                       : right.type->isFourState();
    uint32_t ty = bitsType(width, false, four);
    return push({Node::Plain,
                 simpleExpr("member", [&](JsonWriter& jw) {
                     jw.key("base");
                     jw.u64(r);
                     jw.key("lo");
                     jw.u64(lo);
                     jw.key("width");
                     jw.u64(width);
                 }, ty, sp),
                 ty});
}

uint32_t Emitter::emitSelect(const Expression& e) {
    Sp sp = spanOf(e.sourceRange);
    auto ty = typeOf(*e.type);
    const Expression* valueE;
    if (e.kind == ExpressionKind::ElementSelect) valueE = &e.as<ElementSelectExpression>().value();
    else valueE = &e.as<RangeSelectExpression>().value();
    const Type& vt = valueE->type->getCanonicalType();
    bool packed = vt.isIntegral();
    bool unpackedArray = vt.kind == SymbolKind::FixedSizeUnpackedArrayType;
    const char* en = "ExpressionKind";
    std::string kind(toString(e.kind));
    // An indexed slice `a[i +: n]` of an unpacked array has no form in the exchange.
    if (e.kind == ExpressionKind::RangeSelect && unpackedArray &&
        e.as<RangeSelectExpression>().getSelectionKind() != RangeSelectionKind::Simple)
        return pushUnsup(useAttr("array:indexed slice", sp), tyOrPlaceholder(*e.type), sp);
    if (!ty || (!packed && !unpackedArray)) {
        // Dynamic arrays, queues and associative arrays name their own type.
        if (!packed && !unpackedArray) {
            auto use = useTypeAttr(vt, sp);
            if (!use) return errorPlaceholder(e);
            return pushUnsup(*use, tyOrPlaceholder(*e.type), sp);
        }
        return unsupExpr(e, en, kind);
    }
    ConstantRange range = vt.getFixedRange();
    uint32_t elemW = 0;
    if (const Type* et = vt.getArrayElementType(); et && et->isIntegral())
        elemW = static_cast<uint32_t>(et->getBitWidth());
    if (e.kind == ExpressionKind::ElementSelect) {
        auto& s = e.as<ElementSelectExpression>();
        if (!packed) {
            // The element of an unpacked array has the element type of the array.
        } else {
            elemW = static_cast<uint32_t>(e.type->getBitWidth());
        }
        uint32_t base = expr(s.value());
        uint32_t index = expr(s.selector());
        return push({Node::Plain,
                     simpleExpr("index", [&](JsonWriter& w) {
                         w.key("base");
                         w.u64(base);
                         w.key("index");
                         w.u64(index);
                         w.key("left");
                         w.i64(range.left);
                         w.key("right");
                         w.i64(range.right);
                         w.key("elem");
                         w.u64(elemW);
                     }, *ty, sp),
                     *ty});
    }
    auto& s = e.as<RangeSelectExpression>();
    // slang leaves a select against the declared direction in the tree only in a branch that is
    // never evaluated, with a type in the declared direction; its bounds go the same way.
    auto inDirection = [&](auto& msb, auto& lsb) {
        if (range.width() > 1 && msb != lsb && (*msb > *lsb) != range.isDescending())
            std::swap(msb, lsb);
    };
    // A slice `a[i:j]` of an unpacked array is a `range` node with constant bounds; its type is
    // the unpacked array type of the slice (IEEE 1800-2023 7.4.5, page 156).
    if (unpackedArray && s.getSelectionKind() == RangeSelectionKind::Simple) {
        auto msb = evalInt(s.left());
        auto lsb = evalInt(s.right());
        if (!msb || !lsb) return bail(e, "UnsupportedByWorker", "the bounds of a slice are not constants");
        inDirection(msb, lsb);
        uint32_t base = expr(s.value());
        return push({Node::Plain,
                     simpleExpr("range", [&](JsonWriter& w) {
                         w.key("base");
                         w.u64(base);
                         w.key("msb");
                         w.i64(*msb);
                         w.key("lsb");
                         w.i64(*lsb);
                         w.key("left");
                         w.i64(range.left);
                         w.key("right");
                         w.i64(range.right);
                         w.key("elem");
                         w.u64(elemW);
                     }, *ty, sp),
                     *ty});
    }
    if (!packed || !e.type->isIntegral())
        return bail(e, "UnsupportedByWorker", "a range select of a value that is not packed");
    if (elemW == 0) elemW = 1;
    if (s.getSelectionKind() == RangeSelectionKind::Simple) {
        auto msb = evalInt(s.left());
        auto lsb = evalInt(s.right());
        if (!msb || !lsb) return bail(e, "UnsupportedByWorker", "the bounds of a part select are not constants");
        inDirection(msb, lsb);
        uint32_t base = expr(s.value());
        return push({Node::Plain,
                     simpleExpr("range", [&](JsonWriter& w) {
                         w.key("base");
                         w.u64(base);
                         w.key("msb");
                         w.i64(*msb);
                         w.key("lsb");
                         w.i64(*lsb);
                         w.key("left");
                         w.i64(range.left);
                         w.key("right");
                         w.i64(range.right);
                         w.key("elem");
                         w.u64(elemW);
                     }, *ty, sp),
                     *ty});
    }
    auto width = evalInt(s.right());
    if (!width || *width < 1 || *width > UINT32_MAX)
        return bail(e, "UnsupportedByWorker", "the width of an indexed part select is not a positive constant");
    uint32_t base = expr(s.value());
    uint32_t start = expr(s.left());
    bool up = s.getSelectionKind() == RangeSelectionKind::IndexedUp;
    return push({Node::Plain,
                 simpleExpr("part", [&](JsonWriter& w) {
                     w.key("base");
                     w.u64(base);
                     w.key("start");
                     w.u64(start);
                     w.key("width");
                     w.u64(static_cast<uint64_t>(*width));
                     w.key("dir");
                     w.str(up ? "up" : "down");
                     w.key("left");
                     w.i64(range.left);
                     w.key("right");
                     w.i64(range.right);
                     w.key("elem");
                     w.u64(elemW);
                 }, *ty, sp),
                 *ty});
}

uint32_t Emitter::emitMember(const MemberAccessExpression& m, const Expression& e) {
    Sp sp = spanOf(e.sourceRange);
    auto ty = typeOf(*e.type);
    if (!ty) return unsupExpr(e, "ExpressionKind", "MemberAccess");
    if (m.member.kind != SymbolKind::Field)
        return bail(e, "UnsupportedByWorker", "a member select of something that is not a field");
    auto& f = m.member.as<FieldSymbol>();
    const Type& bt = m.value().type->getCanonicalType();
    if (bt.isIntegral() && e.type->isIntegral()) {
        uint32_t w = static_cast<uint32_t>(e.type->getBitWidth());
        uint32_t lo = static_cast<uint32_t>(f.bitOffset);
        uint32_t base = expr(m.value());
        return push({Node::Plain,
                     simpleExpr("member", [&](JsonWriter& wr) {
                         wr.key("base");
                         wr.u64(base);
                         wr.key("lo");
                         wr.u64(lo);
                         wr.key("width");
                         wr.u64(w);
                     }, *ty, sp),
                     *ty});
    }
    if (bt.kind == SymbolKind::UnpackedStructType) {
        uint32_t idx = f.fieldIndex;
        uint32_t base = expr(m.value());
        return push({Node::Plain,
                     simpleExpr("field", [&](JsonWriter& wr) {
                         wr.key("base");
                         wr.u64(base);
                         wr.key("index");
                         wr.u64(idx);
                     }, *ty, sp),
                     *ty});
    }
    // A field of an unpacked union, a class or another base outside the schema names the base.
    auto use = useTypeAttr(bt, sp);
    if (!use) return errorPlaceholder(e);
    return pushUnsup(*use, *ty, sp);
}

uint32_t Emitter::emitCall(const CallExpression& c, const Expression& e) {
    Sp sp = spanOf(e.sourceRange);
    if (c.thisClass()) return pushUnsup(useAttr("type:class", sp), tyOrPlaceholder(*e.type), sp);
    if (c.isSystemCall()) {
        std::string name(c.getSubroutineName());
        // A built-in method of an array, an enum or an event is not a system name.
        if (name.empty() || name[0] != '$') {
            uint32_t use = addConstruct("lexical", "built-in method call", sp);
            return pushUnsup(use, tyOrPlaceholder(*e.type), sp);
        }
        const KindRow* row = findKind("SystemSubroutine", name);
        if (!row) missingKind("SystemSubroutine", name);
        static const std::set<std::string> native = {"$signed", "$unsigned", "$countones", "$onehot",
                                                      "$onehot0"};
        auto ty = typeOf(*e.type);
        if (!ty && !e.type->isVoid()) return unsupExpr(e, "ExpressionKind", "Call");
        if (row->yes && !native.count(name))
            return bail(e, "UnsupportedByWorker",
                        name + " could not be evaluated to a constant");
        if (!native.count(name) || !ty) {
            uint32_t use = useKind("SystemSubroutine", name, sp);
            return pushUnsup(use, tyOrPlaceholder(*e.type), sp);
        }
        std::vector<uint32_t> args;
        for (auto* a : c.arguments()) args.push_back(expr(*a));
        return push({Node::Plain,
                     simpleExpr("sys", [&](JsonWriter& w) {
                         w.key("name");
                         w.str(name);
                         w.key("args");
                         w.beginArray();
                         for (auto a : args) w.u64(a);
                         w.endArray();
                     }, *ty, sp),
                     *ty});
    }
    const SubroutineSymbol* sub = std::get<const SubroutineSymbol*>(c.subroutine);
    if (sub->flags.has(MethodFlags::DPIImport)) {
        uint32_t u = dpiRecord(*sub, sp);
        return pushUnsup(u, tyOrPlaceholder(*e.type), sp);
    }
    // A task or function of an interface is an error when a call reaches it, as the module
    // rule is for a subroutine: the call is the record.
    for (const Scope* sc = sub->getParentScope(); sc; sc = sc->asSymbol().getParentScope()) {
        if (sc->asSymbol().kind != SymbolKind::InstanceBody) continue;
        auto* pi = sc->asSymbol().as<InstanceBodySymbol>().parentInstance;
        if (pi && pi->isInterface())
            return pushUnsup(addConstruct("interface", "interface task or function", sp),
                             tyOrPlaceholder(*e.type), sp);
        break;
    }
    uint32_t index = subFor(*sub);
    uint32_t ty = typeOf(*e.type).value_or(placeholderType());
    std::vector<uint32_t> args;
    for (auto* a : c.arguments()) args.push_back(expr(*a));
    return push({Node::Plain,
                 simpleExpr("call", [&](JsonWriter& w) {
                     w.key("sub");
                     w.u64(index);
                     w.key("args");
                     w.beginArray();
                     for (auto a : args) w.u64(a);
                     w.endArray();
                 }, ty, sp),
                 ty});
}

// ---------------------------------------------------------------------------------------
// Statements

uint32_t Emitter::intraUse(const TimingControl& t, const Sp& sp) {
    switch (t.kind) {
    case TimingControlKind::Delay:
    case TimingControlKind::Delay3:
    case TimingControlKind::OneStepDelay: return useAttr("intra:delay", sp);
    case TimingControlKind::SignalEvent:
    case TimingControlKind::EventList:
    case TimingControlKind::ImplicitEvent:
    case TimingControlKind::BlockEventList: return useAttr("intra:event", sp);
    case TimingControlKind::RepeatedEvent: return useAttr("intra:repeat", sp);
    default: return useKind("TimingControlKind", toString(t.kind), sp);
    }
}

uint32_t Emitter::pushStmt(std::string json) {
    m_.stmts.push_back(std::move(json));
    return static_cast<uint32_t>(m_.stmts.size() - 1);
}

namespace {

std::string mkStmt(const char* tag, const Sp& sp, const std::function<void(JsonWriter&)>& fields,
                   const std::function<void(JsonWriter&, const Sp&)>& putSp) {
    JsonWriter w;
    w.beginObject();
    w.key("k");
    w.str(tag);
    if (fields) fields(w);
    putSp(w, sp);
    w.endObject();
    return w.take();
}

void putOpt(JsonWriter& w, const char* key, const std::optional<uint32_t>& v) {
    w.key(key);
    if (v) w.u64(*v);
    else w.null();
}

void putList(JsonWriter& w, const char* key, const std::vector<uint32_t>& v) {
    w.key(key);
    w.beginArray();
    for (auto i : v) w.u64(i);
    w.endArray();
}

}  // namespace

uint32_t Emitter::unsupStmt(uint32_t use, const Sp& sp) {
    return pushStmt(mkStmt("unsupported", sp,
                           [&](JsonWriter& w) {
                               w.key("use_");
                               w.u64(use);
                           },
                           putSpan));
}

uint32_t Emitter::stmtList(const Statement& body, const Sp& sp) {
    std::vector<uint32_t> items;
    if (body.kind == StatementKind::List) {
        for (auto* c : body.as<StatementList>().list) items.push_back(stmt(*c));
    } else {
        items.push_back(stmt(body));
    }
    return pushStmt(mkStmt("block", sp, [&](JsonWriter& w) { putList(w, "items", items); }, putSpan));
}

uint32_t Emitter::emitTimed(const TimedStatement& t) {
    Sp sp = spanOf(t.sourceRange);
    if (t.timing.kind == TimingControlKind::Delay) {
        // A delay has no effect on the logic: noted, and the statement stays.
        useKind("TimingControlKind", "Delay", spanOf(t.timing.sourceRange));
        return stmt(t.stmt);
    }
    Sp ts = spanOf(t.timing.sourceRange);
    switch (t.timing.kind) {
    case TimingControlKind::SignalEvent:
    case TimingControlKind::EventList:
    case TimingControlKind::ImplicitEvent: return unsupStmt(useAttr("event:inside body", ts), sp);
    case TimingControlKind::Invalid:
        leaveOut(t.sourceRange);
        return pushStmt(mkStmt("empty", sp, nullptr, putSpan));
    default: return unsupStmt(useKind("TimingControlKind", toString(t.timing.kind), ts), sp);
    }
}

uint32_t Emitter::emitCaseStmt(const CaseStatement& c) {
    Sp sp = spanOf(c.sourceRange);
    const char* kind = "case";
    switch (c.condition) {
    case CaseStatementCondition::Normal: kind = "case"; break;
    case CaseStatementCondition::WildcardXOrZ: kind = "casex"; break;
    case CaseStatementCondition::WildcardJustZ: kind = "casez"; break;
    case CaseStatementCondition::Inside: kind = "inside"; break;
    }
    uint32_t sel = exprRoot(c.expr);
    if (c.condition == CaseStatementCondition::Normal && c.expr.type->isIntegral() &&
        constTree(c.expr)) {
        if (auto v = tryEval(c.expr); v && v->hasUnknown())
            addWarning("UnknownCaseSelector",
                       "the selector `" + trimmedText(c.expr) + "` of this `case` is " +
                           v->toString(LiteralBase::Binary) +
                           ", a value with x or z bits; the case equality of IEEE 1800-2023 12.5 "
                           "matches only an item with the same bits, otherwise the default is taken",
                       spanOf(c.expr.sourceRange));
    }
    struct Item {
        std::vector<uint32_t> matches;
        std::vector<RangeItem> ranges;
        uint32_t body;
    };
    std::vector<Item> items;
    for (auto& g : c.items) {
        Item it;
        for (auto* e : g.expressions) {
            if (e->kind == ExpressionKind::ValueRange) {
                // A value range of `case inside` (IEEE 1800-2023 12.5.4, page 324).
                auto& vr = e->as<ValueRangeExpression>();
                if (vr.rangeKind != ValueRangeKind::Simple)
                    return unsupStmt(useAttr("inside:tolerance", spanOf(e->sourceRange)), sp);
                RangeItem r;
                if (!isUnbounded(vr.left())) r.lo = exprRoot(vr.left());
                if (!isUnbounded(vr.right())) r.hi = exprRoot(vr.right());
                it.ranges.push_back(r);
                continue;
            }
            it.matches.push_back(exprRoot(*e));
        }
        it.body = stmt(*g.stmt);
        items.push_back(std::move(it));
    }
    std::optional<uint32_t> def;
    if (c.defaultCase) def = stmt(*c.defaultCase);
    const char* chk = checkName(c.check);
    return pushStmt(mkStmt("case", sp,
                           [&](JsonWriter& w) {
                               w.key("kind");
                               w.str(kind);
                               w.key("check");
                               w.str(chk);
                               w.key("sel");
                               w.u64(sel);
                               w.key("items");
                               w.beginArray();
                               for (auto& it : items) {
                                   w.beginObject();
                                   putList(w, "matches", it.matches);
                                   w.key("ranges");
                                   putRanges(w, it.ranges);
                                   w.key("body");
                                   w.u64(it.body);
                                   w.endObject();
                               }
                               w.endArray();
                               putOpt(w, "default", def);
                           },
                           putSpan));
}

uint32_t Emitter::stmt(const Statement& s) {
    Sp sp = spanOf(s.sourceRange);
    PlaceGuard at(place_, s.sourceRange);
    switch (s.kind) {
    case StatementKind::Invalid:
        leaveOut(s);
        return pushStmt(mkStmt("empty", sp, nullptr, putSpan));
    case StatementKind::Empty: return pushStmt(mkStmt("empty", sp, nullptr, putSpan));
    case StatementKind::List: return stmtList(s, sp);
    case StatementKind::Block: {
        auto& b = s.as<BlockStatement>();
        if (b.blockKind != StatementBlockKind::Sequential) {
            uint32_t use = useAttr("block:fork", sp);
            return unsupStmt(use, sp);
        }
        return stmtList(b.body, sp);
    }
    case StatementKind::ExpressionStatement: {
        auto& es = s.as<ExpressionStatement>();
        const Expression& e = es.expr;
        // String-only logic: a write of a string variable that nothing else depends on.
        if (e.kind == ExpressionKind::Assignment) {
            auto& a = e.as<AssignmentExpression>();
            // An event or repeat control inside the assignment changes the timing of the
            // statements after it, so only an assignment with no timing control is dropped.
            if (stringVarOf(a.left()) && !a.timingControl && sideEffectFree(a.right()))
                return unsupStmt(useAttr("string:assignment", sp), sp);
        }
        if (e.kind == ExpressionKind::Call) {
            auto& c = e.as<CallExpression>();
            if (c.isSystemCall()) {
                std::string name(c.getSubroutineName());
                static const std::set<std::string> formatTasks = {"$sformat", "$swrite", "$swriteb",
                                                               "$swriteh", "$swriteo"};
                if (formatTasks.count(name) && !c.arguments().empty() &&
                    stringVarOf(*c.arguments()[0])) {
                    bool pure = true;
                    for (auto* a : c.arguments().subspan(1)) pure = pure && sideEffectFree(*a);
                    if (pure) return unsupStmt(useAttr("string:formatting", sp), sp);
                }
                static const std::set<std::string> native = {"$signed", "$unsigned", "$countones",
                                                              "$onehot", "$onehot0"};
                if (name.empty() || name[0] != '$') {
                    return unsupStmt(addConstruct("lexical", "built-in method call", sp), sp);
                }
                if (!native.count(name)) {
                    return unsupStmt(useKind("SystemSubroutine", name, sp), sp);
                }
            }
        }
        uint32_t ex = exprRoot(e, true);
        return pushStmt(mkStmt("expr", sp,
                               [&](JsonWriter& w) {
                                   w.key("e");
                                   w.u64(ex);
                               },
                               putSpan));
    }
    case StatementKind::VariableDeclaration: {
        auto& d = s.as<VariableDeclStatement>();
        auto var = varFor(d.symbol);
        if (!var) return unsupStmt(m_.unsupSym.at(&d.symbol), sp);
        if (m_.vars[*var].kind == std::string("variable")) {
            // A static variable of a block lives in the module: its initial value is the
            // value of the variable before any write.
            if (auto* i = d.symbol.getInitializer()) m_.vars[*var].init = exprRoot(*i);
            else if (auto t = typeInit(d.symbol.getType(), sp)) m_.vars[*var].init = *t;
            return pushStmt(mkStmt("empty", sp, nullptr, putSpan));
        }
        std::optional<uint32_t> init;
        if (auto* i = d.symbol.getInitializer()) init = exprRoot(*i);
        else init = typeInit(d.symbol.getType(), sp);
        return pushStmt(mkStmt("local", sp,
                               [&](JsonWriter& w) {
                                   w.key("var");
                                   w.u64(*var);
                                   putOpt(w, "init", init);
                               },
                               putSpan));
    }
    case StatementKind::Return: {
        auto& r = s.as<ReturnStatement>();
        std::optional<uint32_t> e;
        if (r.expr) e = exprRoot(*r.expr);
        return pushStmt(mkStmt("return", sp, [&](JsonWriter& w) { putOpt(w, "e", e); }, putSpan));
    }
    case StatementKind::Continue: return pushStmt(mkStmt("continue", sp, nullptr, putSpan));
    case StatementKind::Break: return pushStmt(mkStmt("break", sp, nullptr, putSpan));
    case StatementKind::Conditional: {
        auto& c = s.as<ConditionalStatement>();
        for (auto& cond : c.conditions)
            if (cond.pattern) return unsupStmt(useAttr("pattern:if", sp), sp);
        {
            std::vector<const Expression*> conds;
            for (auto& cond : c.conditions) conds.push_back(cond.expr);
            warnUnknownConditions(conds, "`if`", false);
        }
        uint32_t cnd = exprRoot(*c.conditions[0].expr);
        uint32_t one = bitsType(1, false, false);
        for (size_t i = 1; i < c.conditions.size(); i++) {
            uint32_t rhs = exprRoot(*c.conditions[i].expr);
            uint32_t prev = cnd;
            cnd = push({Node::Plain,
                        simpleExpr("binary", [&](JsonWriter& w) {
                            w.key("op");
                            w.str("land");
                            w.key("a");
                            w.u64(prev);
                            w.key("b");
                            w.u64(rhs);
                        }, one, sp),
                        one});
        }
        uint32_t t = stmt(c.ifTrue);
        std::optional<uint32_t> f;
        if (c.ifFalse) f = stmt(*c.ifFalse);
        const char* chk = checkName(c.check);
        return pushStmt(mkStmt("if", sp,
                               [&](JsonWriter& w) {
                                   w.key("cond");
                                   w.u64(cnd);
                                   w.key("then_");
                                   w.u64(t);
                                   putOpt(w, "else_", f);
                                   w.key("check");
                                   w.str(chk);
                               },
                               putSpan));
    }
    case StatementKind::Case: return emitCaseStmt(s.as<CaseStatement>());
    case StatementKind::ForLoop: {
        auto& f = s.as<ForLoopStatement>();
        // Loop variables that the loop declares have their own declaration statement in the
        // implicit block that holds the loop.
        std::vector<uint32_t> init;
        for (auto* e : f.initializers) {
            uint32_t ex = exprRoot(*e, true);
            init.push_back(pushStmt(mkStmt("expr", spanOf(e->sourceRange),
                                           [&](JsonWriter& w) {
                                               w.key("e");
                                               w.u64(ex);
                                           },
                                           putSpan)));
        }
        std::optional<uint32_t> cond;
        if (f.stopExpr) cond = exprRoot(*f.stopExpr);
        std::vector<uint32_t> steps;
        for (auto* e : f.steps) steps.push_back(exprRoot(*e, true));
        uint32_t body = stmt(f.body);
        return pushStmt(mkStmt("for", sp,
                               [&](JsonWriter& w) {
                                   putList(w, "init", init);
                                   putOpt(w, "cond", cond);
                                   putList(w, "step", steps);
                                   w.key("body");
                                   w.u64(body);
                               },
                               putSpan));
    }
    case StatementKind::RepeatLoop: {
        auto& r = s.as<RepeatLoopStatement>();
        uint32_t count = exprRoot(r.count);
        uint32_t body = stmt(r.body);
        return pushStmt(mkStmt("repeat", sp,
                               [&](JsonWriter& w) {
                                   w.key("count");
                                   w.u64(count);
                                   w.key("body");
                                   w.u64(body);
                               },
                               putSpan));
    }
    case StatementKind::WhileLoop: {
        auto& l = s.as<WhileLoopStatement>();
        uint32_t cond = exprRoot(l.cond);
        uint32_t body = stmt(l.body);
        return pushStmt(mkStmt("while", sp,
                               [&](JsonWriter& w) {
                                   w.key("cond");
                                   w.u64(cond);
                                   w.key("body");
                                   w.u64(body);
                               },
                               putSpan));
    }
    case StatementKind::DoWhileLoop: {
        auto& l = s.as<DoWhileLoopStatement>();
        uint32_t body = stmt(l.body);
        uint32_t cond = exprRoot(l.cond);
        return pushStmt(mkStmt("do_while", sp,
                               [&](JsonWriter& w) {
                                   w.key("body");
                                   w.u64(body);
                                   w.key("cond");
                                   w.u64(cond);
                               },
                               putSpan));
    }
    case StatementKind::ForeachLoop: {
        auto& f = s.as<ForeachLoopStatement>();
        uint32_t array = exprRoot(f.arrayRef);
        std::vector<std::optional<uint32_t>> vars;
        for (auto& d : f.loopDims) {
            if (!d.loopVar) {
                vars.push_back(std::nullopt);
                continue;
            }
            vars.push_back(varFor(*d.loopVar));
        }
        uint32_t body = stmt(f.body);
        return pushStmt(mkStmt("foreach", sp,
                               [&](JsonWriter& w) {
                                   w.key("array");
                                   w.u64(array);
                                   w.key("vars");
                                   w.beginArray();
                                   for (auto& v : vars) {
                                       if (v) w.u64(*v);
                                       else w.null();
                                   }
                                   w.endArray();
                                   w.key("body");
                                   w.u64(body);
                               },
                               putSpan));
    }
    case StatementKind::Timed: return emitTimed(s.as<TimedStatement>());
    case StatementKind::ImmediateAssertion: {
        auto& a = s.as<ImmediateAssertionStatement>();
        std::string name = a.isDeferred || a.isFinal ? "deferred " : "immediate ";
        switch (a.assertionKind) {
        case AssertionKind::Assert: name += "assert"; break;
        case AssertionKind::Assume: name += "assume"; break;
        default: name += "cover"; break;
        }
        return unsupStmt(addConstruct("verification", name, sp), sp);
    }
    case StatementKind::ConcurrentAssertion: {
        auto& a = s.as<ConcurrentAssertionStatement>();
        const char* name = "assert property";
        switch (a.assertionKind) {
        case AssertionKind::Assert: name = "assert property"; break;
        case AssertionKind::Assume: name = "assume property"; break;
        case AssertionKind::CoverProperty: name = "cover property"; break;
        case AssertionKind::CoverSequence: name = "cover sequence"; break;
        case AssertionKind::Restrict: name = "restrict property"; break;
        case AssertionKind::Expect: name = "expect"; break;
        }
        return unsupStmt(addConstruct("verification", name, sp), sp);
    }
    default: {
        uint32_t use = useKind("StatementKind", toString(s.kind), sp);
        return unsupStmt(use, sp);
    }
    }
}

// ---------------------------------------------------------------------------------------
// Variables, subroutines

// A name inside a path of names joined by dots. A backslash, a dot and a bracket in an
// identifier (an escaped identifier may hold any of them) are escaped with a backslash, so
// two different paths never give the same name.
static std::string escName(std::string_view n) {
    std::string out;
    for (char c : n) {
        if (c == '\\' || c == '.' || c == '[' || c == ']') out.push_back('\\');
        out.push_back(c);
    }
    return out;
}

// The name of a generate block in a path: the name of its construct, and for the iteration of
// a loop the value of the loop variable, as in `g[3]`.
static std::string genName(const GenerateBlockSymbol& g) {
    if (auto* i = g.getArrayIndex()) {
        const Scope* parent = g.getParentScope();
        if (parent && parent->asSymbol().kind == SymbolKind::GenerateBlockArray) {
            auto& a = parent->asSymbol().as<GenerateBlockArraySymbol>();
            return escName(a.getExternalName()) + "[" + i->toString() + "]";
        }
    }
    return escName(g.getExternalName());
}

// True when the declaration of `s` carries the attribute `keep` with no value, a true integer
// value (`keep = 1`) or the string "true" (IEEE 1800-2023 5.12; the meaning of `keep` is the
// worker's, as for other tools that read it).
static bool declaresKeep(Compilation& comp, const Symbol& s) {
    for (auto* a : comp.getAttributes(s)) {
        if (a->name != "keep") continue;
        const ConstantValue& v = a->getValue();
        if (v.isString()) {
            if (v.str() == "true") return true;
        } else if (v.isInteger() && v.isTrue()) {
            return true;
        }
    }
    return false;
}

// True for a variable declared in a block of a procedure that is static by default: it keeps
// its value between runs of the procedure, so it is a variable of the module.
static bool isStaticProcLocal(const Symbol& s) {
    auto* v = s.as_if<VariableSymbol>();
    if (!v || s.kind != SymbolKind::Variable || v->lifetime != VariableLifetime::Static) return false;
    const Scope* sc = s.getParentScope();
    if (!sc || sc->asSymbol().kind != SymbolKind::StatementBlock) return false;
    for (; sc; sc = sc->asSymbol().getParentScope()) {
        switch (sc->asSymbol().kind) {
        case SymbolKind::StatementBlock:
        case SymbolKind::GenerateBlock:
        case SymbolKind::GenerateBlockArray: break;
        case SymbolKind::InstanceBody: return true;
        default: return false;
        }
    }
    return false;
}

std::string Emitter::varName(const Symbol& s) const {
    // A variable in the body of an interface instance of the module is named after the
    // instance, as the variables of the interface are.
    std::string home;
    for (const Scope* sc = s.getParentScope(); sc; sc = sc->asSymbol().getParentScope()) {
        if (sc->asSymbol().kind != SymbolKind::InstanceBody) continue;
        auto it = m_.ifaceBodyName.find(&sc->asSymbol().as<InstanceBodySymbol>());
        if (it != m_.ifaceBodyName.end()) home = it->second + ".";
        break;
    }
    if (isStaticProcLocal(s)) {
        // The path of the blocks, from the module to the declaration. A block without a name
        // is named after its place in the source, so the name needs no counter.
        std::vector<std::string> parts;
        for (const Scope* sc = s.getParentScope(); sc; sc = sc->asSymbol().getParentScope()) {
            const Symbol& as = sc->asSymbol();
            if (as.kind == SymbolKind::GenerateBlock) {
                parts.push_back(genName(as.as<GenerateBlockSymbol>()));
            } else if (as.kind == SymbolKind::StatementBlock) {
                if (!as.name.empty()) {
                    parts.push_back(escName(as.name));
                } else {
                    Sp at = spanOfSym(as);
                    parts.push_back("$b" + std::to_string(at.file) + "_" + std::to_string(at.start));
                }
            } else {
                break;
            }
        }
        std::string out;
        for (auto it = parts.rbegin(); it != parts.rend(); ++it) out += *it + ".";
        return home + out + escName(s.name);
    }
    std::vector<std::string> parts;
    const Scope* sc = s.getParentScope();
    while (sc) {
        const Symbol& as = sc->asSymbol();
        if (as.kind == SymbolKind::GenerateBlock) {
            auto& g = as.as<GenerateBlockSymbol>();
            parts.push_back(genName(g));
        } else if (as.kind != SymbolKind::StatementBlock && as.kind != SymbolKind::Subroutine) {
            break;
        }
        sc = as.getParentScope();
    }
    std::string out;
    for (auto it = parts.rbegin(); it != parts.rend(); ++it) out += *it + ".";
    return home + out + escName(s.name);
}

uint32_t Emitter::registerVar(const Symbol& s, const std::string& name, bool moduleLevel, bool bindSym) {
    uint32_t idx = static_cast<uint32_t>(m_.vars.size());
    m_.vars.emplace_back();
    if (bindSym) m_.varOf[&s] = idx;
    Sp sp = spanOfSym(s);
    if (!moduleLevel && s.kind != SymbolKind::Net && s.kind != SymbolKind::Iterator) {
        if (auto* v = s.as_if<VariableSymbol>(); v && v->lifetime == VariableLifetime::Static) {
            for (const Scope* sc = s.getParentScope(); sc; sc = sc->asSymbol().getParentScope()) {
                if (sc->asSymbol().kind == SymbolKind::Subroutine) {
                    // A static variable keeps its value between calls (IEEE 1800-2023 13.3.2).
                    // Without an initial value it is sent as a local and listed in `statics`
                    // of its subroutine; the lowering refuses a read before a write in a call.
                    // An initial value is set once, not at each call: that is the record.
                    if (v->getInitializer() ||
                        (hasFieldInit(v->getType()) && s.kind != SymbolKind::FormalArgument))
                        addConstruct("declaration", "static", sp);
                    else
                        m_.staticsOf[&sc->asSymbol()].push_back(idx);
                    break;
                }
                if (sc->asSymbol().kind == SymbolKind::InstanceBody) break;
            }
        }
    }
    VarRec rec;
    rec.name = name;
    if (moduleLevel) {
        // A name is its block path with escaped identifiers, so two declarations get one name
        // only when one scope declares the name twice, which slang reports as `Redefinition`
        // (an error here). The second declaration gets a name of its own, so the exchange never
        // holds two variables of one name.
        for (int k = 1; !m_.moduleNames.insert(rec.name).second; ++k)
            rec.name = name + "$redefined" + std::to_string(k);
    }
    rec.span = sp;
    rec.keep = declaresKeep(comp_, s);
    rec.kind = moduleLevel ? "variable" : "local";
    const Type* type = nullptr;
    bool unsup = false;
    std::optional<uint32_t> unsupUse;
    if (s.kind == SymbolKind::Net) {
        auto& n = s.as<NetSymbol>();
        type = &n.getType();
        rec.kind = "wire";
        switch (n.netType.netKind) {
        case NetType::Wire: rec.kind = "wire"; break;
        case NetType::Tri: rec.kind = "tri"; break;
        case NetType::UWire: rec.kind = "uwire"; break;
        case NetType::WAnd: unsup = true; unsupUse = useAttr("net:wand", sp); break;
        case NetType::WOr: unsup = true; unsupUse = useAttr("net:wor", sp); break;
        case NetType::TriAnd: unsup = true; unsupUse = useAttr("net:triand", sp); break;
        case NetType::TriOr: unsup = true; unsupUse = useAttr("net:trior", sp); break;
        case NetType::Tri0: unsup = true; unsupUse = useAttr("net:tri0", sp); break;
        case NetType::Tri1: unsup = true; unsupUse = useAttr("net:tri1", sp); break;
        case NetType::TriReg: unsup = true; unsupUse = useAttr("net:trireg", sp); break;
        case NetType::Supply0: unsup = true; unsupUse = useAttr("net:supply0", sp); break;
        case NetType::Supply1: unsup = true; unsupUse = useAttr("net:supply1", sp); break;
        case NetType::Interconnect: unsup = true; unsupUse = useAttr("net:interconnect", sp); break;
        case NetType::UserDefined: unsup = true; unsupUse = useAttr("net:nettype", sp); break;
        case NetType::Unknown: break;
        }
        if (!unsup) netConstructs(n, sp);
    } else if (auto* v = s.as_if<ValueSymbol>()) {
        type = &v->getType();
    }
    if (!type && !unsup) rec.ty = placeholderType();
    if (!unsup && type) {
        if (auto t = typeOf(*type)) {
            rec.ty = *t;
        } else {
            // A type that slang reported as an error has no record.
            if (isStringVar(s)) unsupUse = useAttr("type:string variable", sp);
            else unsupUse = useTypeAttr(*type, sp);
            unsup = unsupUse.has_value();
            rec.ty = placeholderType();
        }
    }
    if (unsup) {
        rec.ty = placeholderType();
        m_.unsupSym[&s] = *unsupUse;
    }
    m_.vars[idx] = std::move(rec);
    return idx;
}

void Emitter::netConstructs(const NetSymbol& n, const Sp& sp) {
    auto [s0, s1] = n.getDriveStrength();
    auto strength = [&](const char* side, std::optional<DriveStrength> s) {
        if (!s) return;
        const char* name = "strong";
        switch (*s) {
        case DriveStrength::Supply: name = "supply"; break;
        case DriveStrength::Strong: name = "strong"; break;
        case DriveStrength::Pull: name = "pull"; break;
        case DriveStrength::Weak: name = "weak"; break;
        case DriveStrength::HighZ: name = "highz"; break;
        }
        useAttr(std::string(side) + ":" + name, sp);
    };
    strength("drive0", s0);
    strength("drive1", s1);
    if (auto c = n.getChargeStrength()) {
        const char* name = "medium";
        switch (*c) {
        case ChargeStrength::Small: name = "small"; break;
        case ChargeStrength::Medium: name = "medium"; break;
        case ChargeStrength::Large: name = "large"; break;
        }
        useAttr(std::string("charge:") + name, sp);
    }
    if (n.getDelay()) useAttr("delay:net", sp);
}

std::optional<uint32_t> Emitter::varFor(const Symbol& s) {
    auto it = m_.varOf.find(&s);
    uint32_t idx;
    if (it != m_.varOf.end()) {
        idx = it->second;
    } else {
        const Scope* sc = s.getParentScope();
        bool moduleLevel = sc && (sc->asSymbol().kind == SymbolKind::InstanceBody ||
                                  sc->asSymbol().kind == SymbolKind::GenerateBlock);
        if (s.kind == SymbolKind::FormalArgument || s.kind == SymbolKind::Iterator) moduleLevel = false;
        if (isStaticProcLocal(s)) moduleLevel = true;
        idx = registerVar(s, varName(s), moduleLevel);
    }
    if (m_.unsupSym.count(&s)) return std::nullopt;
    return idx;
}

uint32_t Emitter::subFor(const SubroutineSymbol& s) {
    auto it = m_.subOf.find(&s);
    if (it != m_.subOf.end()) return it->second;
    uint32_t idx = static_cast<uint32_t>(m_.subs.size());
    m_.subs.emplace_back();
    m_.subOf[&s] = idx;
    m_.subQueue.push_back(&s);
    return idx;
}

void Emitter::drainSubs() {
    while (m_.subDone < m_.subQueue.size()) {
        const SubroutineSymbol* s = m_.subQueue[m_.subDone++];
        emitSubBody(*s, m_.subOf.at(s));
    }
}

void Emitter::emitSubBody(const SubroutineSymbol& s, uint32_t index) {
    Sp sp = spanOfSym(s);
    std::optional<uint32_t> ret;
    if (s.returnValVar) {
        if (auto v = varFor(*s.returnValVar)) ret = v;
        // The result starts with the member initial values of its type (7.2.2); a subroutine
        // variable has no initial value in the exchange, so this is not carried.
        if (hasFieldInit(s.returnValVar->getType()))
            addConstruct("type", "struct field initial value", spanOfSym(*s.returnValVar));
    }
    struct Arg {
        const char* dir;
        uint32_t var;
    };
    std::vector<Arg> args;
    for (auto* a : s.getArguments()) {
        if (a->direction == ArgumentDirection::Ref) addConstruct("subroutine", "ref", spanOfSym(*a));
        varFor(*a);
        if (a->direction == ArgumentDirection::Out && hasFieldInit(a->getType()))
            addConstruct("type", "struct field initial value", spanOfSym(*a));
        args.push_back({dirName(a->direction), m_.varOf.at(a)});
    }
    uint32_t body = stmt(s.getBody());
    JsonWriter w;
    w.beginObject();
    w.key("name");
    w.str(s.name);
    putOpt(w, "ret", ret);
    w.key("args");
    w.beginArray();
    for (auto& a : args) {
        w.beginObject();
        w.key("dir");
        w.str(a.dir);
        w.key("var");
        w.u64(a.var);
        w.endObject();
    }
    w.endArray();
    w.key("body");
    w.u64(body);
    std::vector<uint32_t> statics;
    if (auto it = m_.staticsOf.find(&s); it != m_.staticsOf.end()) statics = it->second;
    // slang gives the result variable an automatic lifetime; in a static subroutine it is
    // static like the arguments (IEEE 1800-2023 13.4.2).
    if (ret && s.defaultLifetime == VariableLifetime::Static &&
        std::find(statics.begin(), statics.end(), *ret) == statics.end())
        statics.push_back(*ret);
    std::sort(statics.begin(), statics.end());
    w.key("statics");
    w.beginArray();
    for (uint32_t v : statics) w.u64(v);
    w.endArray();
    putSpan(w, sp);
    w.endObject();
    m_.subs[index] = w.take();
}

// ---------------------------------------------------------------------------------------
// Modules

// An array of instances is one instance per element, named like `u[0]`; a nested array adds
// one index per level.
void Emitter::expandArray(const InstanceArraySymbol& a, const std::string& name,
                          const std::string& esc, const std::string& prefix,
                          const std::function<void(const Symbol&, const std::string&)>& f) {
    // slang stores the elements lowest index first, whatever the direction of the range, so
    // element k has the declared index `lower() + k`.
    int32_t idx = a.range.lower();
    for (auto* e : a.elements) {
        std::string idxs = "[" + std::to_string(idx) + "]";
        idx++;
        if (e->kind == SymbolKind::InstanceArray) {
            expandArray(e->as<InstanceArraySymbol>(), name + idxs, esc + idxs, prefix, f);
        } else {
            instName_[e] = name + idxs;
            instEsc_[e] = esc + idxs;
            f(*e, prefix);
        }
    }
}

void Emitter::walkMembers(const Scope& scope, const std::string& prefix,
                          const std::function<void(const Symbol&, const std::string&)>& f) {
    for (auto& m : scope.members()) {
        if (m.kind == SymbolKind::GenerateBlock) {
            auto& g = m.as<GenerateBlockSymbol>();
            if (g.isUninstantiated) continue;
            walkMembers(g, prefix + genName(g) + ".", f);
        } else if (m.kind == SymbolKind::InstanceArray) {
            expandArray(m.as<InstanceArraySymbol>(), std::string(m.as<InstanceArraySymbol>().name),
                        escName(m.as<InstanceArraySymbol>().name), prefix, f);
        } else if (m.kind == SymbolKind::GenerateBlockArray) {
            auto& a = m.as<GenerateBlockArraySymbol>();
            for (auto* g : a.entries) {
                if (g->isUninstantiated) continue;
                walkMembers(*g, prefix + genName(*g) + ".", f);
            }
        } else {
            f(m, prefix);
        }
    }
}

void Emitter::walkInstances(const InstanceBodySymbol& body,
                            const std::function<void(const InstanceSymbol&)>& f) {
    walkMembers(body, "", [&](const Symbol& s, const std::string&) {
        if (s.kind == SymbolKind::Instance) {
            auto& i = s.as<InstanceSymbol>();
            if (i.isModule()) f(i);
        }
    });
}

// The key of a type parameter value: the type with every typedef expanded, at every depth, so
// that two typedefs of the same name and path but different content differ. Two identical
// anonymous types of different places may get different keys; that only splits a module.
static std::string typeKey(const Type& t) {
    TypePrinter printer;
    printer.options.skipTypeDefs = true;
    printer.append(t.getCanonicalType());
    return printer.toString();
}

std::string Emitter::shapeKey(const InstanceBodySymbol& body) {
    std::string key(body.getDefinition().name);
    key += "(";
    bool first = true;
    for (auto* p : body.getParameters()) {
        if (p->isLocalParam()) continue;
        if (!first) key += ",";
        first = false;
        key += std::string(p->symbol.name) + "=";
        if (p->symbol.kind == SymbolKind::Parameter)
            key += p->symbol.as<ParameterSymbol>().getValue().toString();
        else if (p->symbol.kind == SymbolKind::TypeParameter)
            key += typeKey(p->symbol.as<TypeParameterSymbol>().targetType.getType());
    }
    key += ")";
    // The signals of an interface port are ports of the module, so the interface that is
    // connected and its modport are part of the shape.
    for (auto* p : body.getPortList()) {
        if (p->kind != SymbolKind::InterfacePort) continue;
        auto conn = p->as<InterfacePortSymbol>().getConnection();
        key += "|" + std::string(p->name) + ":" + connKey(conn.first) + "." +
               std::string(conn.second ? conn.second->name : std::string_view());
    }
    return key;
}

void Emitter::collectShapes() {
    std::vector<const InstanceSymbol*> tops;
    for (auto* t : comp_.getRoot().topInstances) tops.push_back(t);
    std::stable_sort(tops.begin(), tops.end(), [](const InstanceSymbol* a, const InstanceSymbol* b) {
        return a->getDefinition().name < b->getDefinition().name;
    });
    std::set<std::string> inProgress;
    std::function<void(const InstanceBodySymbol&)> visit = [&](const InstanceBodySymbol& body) {
        std::string key = shapeKey(body);
        if (shapeIdx_.count(key) || inProgress.count(key)) return;
        inProgress.insert(key);
        walkInstances(body, [&](const InstanceSymbol& child) { visit(child.body); });
        inProgress.erase(key);
        shapeIdx_[key] = static_cast<uint32_t>(shapes_.size());
        shapes_.push_back({&body, key});
    };
    for (auto* t : tops) {
        visit(t->body);
        uint32_t idx = shapeIdx_.at(shapeKey(t->body));
        if (std::find(tops_.begin(), tops_.end(), idx) == tops_.end()) tops_.push_back(idx);
    }
}

// The ports that the exchange holds, for a module and for every instance of it. A port that
// cannot be held is left out on both sides and, once per module (`record`), is a record. An
// interface port stays in its place and is flattened by `ifacePorts`.
std::vector<Emitter::PortEntry> Emitter::portEntries(const InstanceBodySymbol& body, const Sp& sp,
                                                     bool record) {
    std::vector<PortEntry> out;
    for (auto* p : body.getPortList()) {
        if (p->kind == SymbolKind::Port) {
            auto& q = p->as<PortSymbol>();
            if (q.internalSymbol) out.push_back({&q, nullptr});
            else if (record) useAttr("port:no symbol", spanOfSym(q));
        } else if (p->kind == SymbolKind::MultiPort) {
            if (record) useAttr("port:multi", spanOfSym(*p));
        } else if (p->kind == SymbolKind::InterfacePort) {
            out.push_back({nullptr, &p->as<InterfacePortSymbol>()});
        } else if (record) {
            useKind("SymbolKind", toString(p->kind), sp);
        }
    }
    return out;
}

// The leaf instances of an interface connection, each with the name of the port element:
// `p` for a scalar port, `p[3]` for an element of an array port. The elements of the
// connection go to the elements of the port by position, the left one first. slang stores the
// elements of an array lowest index first, so the left element of a descending range is the
// last one stored.
void Emitter::ifaceLeaves(const Symbol& conn, std::span<const ConstantRange> dims,
                          const std::string& name,
                          std::vector<std::pair<std::string, const InstanceSymbol*>>& out,
                          bool& ok) {
    if (dims.empty()) {
        if (conn.kind == SymbolKind::Instance && conn.as<InstanceSymbol>().isInterface())
            out.emplace_back(name, &conn.as<InstanceSymbol>());
        else
            ok = false;
        return;
    }
    if (conn.kind != SymbolKind::InstanceArray) {
        ok = false;
        return;
    }
    auto& a = conn.as<InstanceArraySymbol>();
    if (a.elements.size() != dims[0].width()) {
        ok = false;
        return;
    }
    int32_t step = dims[0].left <= dims[0].right ? 1 : -1;
    int32_t idx = dims[0].left;
    bool ascending = a.range.left <= a.range.right;
    size_t n = a.elements.size();
    for (size_t pos = 0; pos < n; pos++) {
        auto* el = a.elements[ascending ? pos : n - 1 - pos];
        ifaceLeaves(*el, dims.subspan(1), name + "[" + std::to_string(idx) + "]", out, ok);
        idx += step;
    }
}

// The signals of the interface ports of a body, in the order of the ports. The signals of a
// port are the ports of its modport, in the order of the modport, with the direction of the
// modport; an interface array gives them for each element. Nothing else of the interface
// crosses the port, so the module has one port per signal and no hierarchical name.
std::vector<std::pair<const InterfacePortSymbol*, std::vector<Emitter::IfaceMember>>>
Emitter::ifacePorts(const InstanceBodySymbol& body, const InstanceSymbol* inst, bool record) {
    std::vector<std::pair<const InterfacePortSymbol*, std::vector<IfaceMember>>> out;
    for (auto* p : body.getPortList()) {
        if (p->kind != SymbolKind::InterfacePort) continue;
        std::unordered_set<const Symbol*> seen;
        auto& port = p->as<InterfacePortSymbol>();
        Sp ps = spanOfSym(port);
        out.emplace_back(&port, std::vector<IfaceMember>());
        auto& members = out.back().second;
        InterfacePortSymbol::IfaceConn conn;
        if (inst) {
            const PortConnection* pc = inst->getPortConnection(port);
            if (pc) conn = pc->getIfaceConn();
        } else {
            conn = port.getConnection();
        }
        // An unconnected port is slang's error; it has no signals.
        if (!conn.first) continue;
        if (port.isGeneric) {
            if (record) m_.badIfacePorts.insert(&port);
            if (record)
                addError("GenericInterfacePort",
                         "the interface port `" + std::string(port.name) +
                             "` is generic (`interface`); name the interface in the port declaration",
                         ps);
            continue;
        }
        if (!conn.second) {
            if (record) m_.badIfacePorts.insert(&port);
            if (record)
                addError("InterfacePortNoModport",
                         "the interface port `" + std::string(port.name) +
                             "` has no modport, so its signals have no direction (without a modport they are inout or ref); name a modport in the port declaration or in the connection",
                         ps);
            continue;
        }
        std::vector<ConstantRange> dims;
        if (auto r = port.getDeclaredRange()) dims.assign(r->begin(), r->end());
        std::vector<std::pair<std::string, const InstanceSymbol*>> leaves;
        bool ok = true;
        ifaceLeaves(*conn.first, dims, escName(port.name), leaves, ok);
        std::string modport(conn.second->name);
        bool clash = false;
        std::vector<IfaceMember> mine;
        if (ok) {
            for (auto& [leafName, leaf] : leaves) {
                const Symbol* mps = leaf->body.find(modport);
                if (!mps || mps->kind != SymbolKind::Modport) {
                    ok = false;
                    break;
                }
                for (auto& m : mps->as<ModportSymbol>().members()) {
                    if (m.kind != SymbolKind::ModportPort) {
                        // A task or function of the interface is an error when a call reaches
                        // it (`emitCall`), as in a module.
                        if (m.kind == SymbolKind::Subroutine || m.kind == SymbolKind::MethodPrototype)
                            continue;
                        const KindRow* row = findKind("SymbolKind", toString(m.kind));
                        if (!row) missingKind("SymbolKind", toString(m.kind));
                        if (!row->yes && record) addConstruct(row->context, row->name, spanOfSym(m));
                        continue;
                    }
                    auto& mp = m.as<ModportPortSymbol>();
                    Sp ms = spanOfSym(mp);
                    if (!mp.internalSymbol) {
                        if (record) addConstruct("interface", "modport expression", ms);
                        continue;
                    }
                    if (mp.direction == ArgumentDirection::InOut) {
                        if (record) addConstruct("interface", "interface inout", ms);
                        continue;
                    }
                    if (mp.direction == ArgumentDirection::Ref) {
                        if (record) addConstruct("hierarchy", "ref port", ms);
                        continue;
                    }
                    // A port of the interface listed in the modport (`clk`) stands for the
                    // variable or net behind the port.
                    const Symbol* sym = mp.internalSymbol;
                    if (sym->kind == SymbolKind::Port) sym = sym->as<PortSymbol>().internalSymbol;
                    if (!sym || (sym->kind != SymbolKind::Variable && sym->kind != SymbolKind::Net)) {
                        const KindRow* row = findKind("SymbolKind", toString(mp.internalSymbol->kind));
                        if (!row) missingKind("SymbolKind", toString(mp.internalSymbol->kind));
                        if (!row->yes && record) addConstruct(row->context, row->name, ms);
                        continue;
                    }
                    if (!seen.insert(sym).second) {
                        clash = true;
                        continue;
                    }
                    mine.push_back({leafName + "." + escName(mp.name), mp.direction, sym});
                }
            }
        }
        if (!ok) {
            // slang refuses a connection to an array of another size or to another modport.
            if (record) m_.badIfacePorts.insert(&port);
            if (!anyError()) throw std::logic_error("an interface connection that slang accepts does not match its port");
            continue;
        }
        if (clash) {
            if (record) m_.badIfacePorts.insert(&port);
            if (record)
                addError("InterfacePortAlias",
                         "the interface port `" + std::string(port.name) +
                             "` reaches an interface instance that another port of the module reaches too; one instance can be connected to one port of a module",
                         ps);
            continue;
        }
        members = std::move(mine);
    }
    return out;
}

// The key of an interface connection: the shape of the interface instance, or the count and
// the shape of the first element of an array.
std::string Emitter::connKey(const Symbol* conn) {
    if (!conn) return "-";
    if (conn->kind == SymbolKind::Instance) return shapeKey(conn->as<InstanceSymbol>().body);
    if (conn->kind == SymbolKind::InstanceArray) {
        auto& a = conn->as<InstanceArraySymbol>();
        if (a.elements.empty()) return "[0]";
        return "[" + std::to_string(a.elements.size()) + "]" + connKey(a.elements[0]);
    }
    return "?";
}

uint32_t Emitter::refNode(uint32_t var, const Sp& sp) {
    uint32_t ty = m_.vars[var].ty;
    return push({Node::Plain,
                 simpleExpr("ref", [&](JsonWriter& w) {
                     w.key("var");
                     w.u64(var);
                 }, ty, sp),
                 ty});
}

void Emitter::emitProc(const ProceduralBlockSymbol& p) {
    Sp sp = spanOfSym(p);
    if (p.procedureKind == ProceduralBlockKind::Initial || p.procedureKind == ProceduralBlockKind::Final) {
        useKind("ProceduralBlockKind", toString(p.procedureKind), sp);
        return;
    }
    const Statement& body = p.getBody();
    if (p.isFromAssertion) {
        // The assertion statement records itself; no procedure is sent. It holds no logic, so
        // an invalid one leaves none out.
        size_t before = m_.stmts.size();
        auto leftOut = leftOut_;
        stmt(body);
        m_.stmts.resize(before);
        leftOut_ = std::move(leftOut);
        return;
    }
    const char* kind = "always";
    switch (p.procedureKind) {
    case ProceduralBlockKind::AlwaysComb: kind = "always_comb"; break;
    case ProceduralBlockKind::AlwaysFF: kind = "always_ff"; break;
    case ProceduralBlockKind::AlwaysLatch: kind = "always_latch"; break;
    default: kind = "always"; break;
    }
    // The timing control at the head of the body.
    const Statement* inner = &body;
    const TimingControl* timing = nullptr;
    if (body.kind == StatementKind::Timed) {
        timing = &body.as<TimedStatement>().timing;
        inner = &body.as<TimedStatement>().stmt;
    }
    struct Ev {
        const char* edge;
        uint32_t expr;
    };
    std::vector<Ev> events;
    enum { None, Implicit, Events } tk = None;
    if (!timing) {
        if (p.procedureKind == ProceduralBlockKind::AlwaysComb ||
            p.procedureKind == ProceduralBlockKind::AlwaysLatch)
            tk = Implicit;
    } else {
        std::function<void(const TimingControl&)> addEvent = [&](const TimingControl& t) {
            if (t.kind == TimingControlKind::SignalEvent) {
                auto& se = t.as<SignalEventControl>();
                if (se.iffCondition) useAttr("event:iff", spanOf(t.sourceRange));
                const char* edge = "any";
                if (se.edge == EdgeKind::PosEdge) edge = "pos";
                else if (se.edge == EdgeKind::NegEdge) edge = "neg";
                events.push_back({edge, exprRoot(se.expr)});
            } else if (t.kind == TimingControlKind::EventList) {
                for (auto* c : t.as<EventListControl>().events) addEvent(*c);
            } else {
                useKind("TimingControlKind", toString(t.kind), spanOf(t.sourceRange));
            }
        };
        if (timing->kind == TimingControlKind::ImplicitEvent) {
            tk = Implicit;
        } else if (timing->kind == TimingControlKind::SignalEvent ||
                   timing->kind == TimingControlKind::EventList) {
            tk = Events;
            addEvent(*timing);
        } else {
            useKind("TimingControlKind", toString(timing->kind), spanOf(timing->sourceRange));
        }
    }
    uint32_t b = stmt(*inner);
    JsonWriter w;
    w.beginObject();
    w.key("kind");
    w.str(kind);
    w.key("timing");
    w.beginObject();
    w.key("k");
    w.str(tk == None ? "none" : tk == Implicit ? "implicit" : "events");
    if (tk == Events) {
        w.key("events");
        w.beginArray();
        for (auto& e : events) {
            w.beginObject();
            w.key("edge");
            w.str(e.edge);
            w.key("expr");
            w.u64(e.expr);
            w.endObject();
        }
        w.endArray();
    }
    w.endObject();
    w.key("body");
    w.u64(b);
    putSpan(w, sp);
    w.endObject();
    m_.procs.push_back(w.take());
}

void Emitter::emitInstance(const InstanceSymbol& inst, const std::string& prefix) {
    Sp sp = spanOfSym(inst);
    auto it = shapeIdx_.find(shapeKey(inst.body));
    if (it == shapeIdx_.end()) return;
    auto entries = portEntries(inst.body, sp, false);
    auto ifaces = ifacePorts(inst.body, &inst, false);
    std::vector<std::optional<uint32_t>> conns;
    for (auto& e : entries) {
        if (e.port) {
            const PortConnection* pc = inst.getPortConnection(*e.port);
            const Expression* x = pc ? pc->getExpression() : nullptr;
            if (x) conns.push_back(exprRoot(*x));
            else conns.push_back(std::nullopt);
            continue;
        }
        // An interface port is one connection for each signal of its modport: the variable
        // of this module that stands for the signal of the interface instance.
        const InterfacePortSymbol* parentPort = nullptr;
        if (const PortConnection* pc = inst.getPortConnection(*e.iface)) {
            if (const Expression* ex = pc->getExpression();
                ex && ex->kind == ExpressionKind::ArbitrarySymbol) {
                auto& ase = ex->as<ArbitrarySymbolExpression>();
                if (!ase.hierRef.path.empty() &&
                    ase.hierRef.path[0].symbol->kind == SymbolKind::InterfacePort) {
                    parentPort = &ase.hierRef.path[0].symbol->as<InterfacePortSymbol>();
                }
            }
        }
        for (auto& [port, members] : ifaces) {
            if (port != e.iface) continue;
            for (auto& m : members) {
                std::optional<uint32_t> varId;
                if (parentPort) {
                    if (auto iv = m_.ifaceVarOf.find({parentPort, m.sym}); iv != m_.ifaceVarOf.end())
                        varId = iv->second;
                } else {
                    if (auto v = m_.varOf.find(m.sym); v != m_.varOf.end()) varId = v->second;
                }
                if (!varId) {
                    // The modport of the port of this module is another one than the modport of
                    // the instance, which slang refuses (`ModportConnMismatch`); the worker
                    // only checks that slang has reported an error.
                    if (!anyError())
                        throw std::logic_error("an interface signal of an instance is not a variable of the module");
                    conns.push_back(std::nullopt);
                } else if (auto u = m_.unsupSym.find(m.sym); u != m_.unsupSym.end()) {
                    // A signal of a type outside the schema: its record exists.
                    conns.push_back(pushUnsup(u->second, m_.vars[*varId].ty, sp));
                } else {
                    conns.push_back(refNode(*varId, sp));
                }
            }
        }
    }
    JsonWriter w;
    w.beginObject();
    w.key("name");
    {
        auto n = instEsc_.find(&inst);
        // The name is unique in the module: the path of the generate blocks leads it and the
        // name is escaped, as the name of a variable is.
        w.str(prefix + (n == instEsc_.end() ? escName(inst.name) : n->second));
    }
    w.key("module");
    w.u64(it->second);
    w.key("library_cell");
    w.null();
    w.key("conn_names");
    w.beginArray();
    w.endArray();
    w.key("conns");
    w.beginArray();
    for (auto& c : conns) {
        if (c) w.u64(*c);
        else w.null();
    }
    w.endArray();
    putSpan(w, sp);
    w.endObject();
    m_.insts.push_back(w.take());
}

// An interface instance is part of the module that declares it: its variables and nets are
// variables of the module, named `<instance>.<signal>`, and its continuous assignments and
// procedures run in the module. The ports of the interface (`clk`) are driven by their
// connections like the ports of a module.
void Emitter::emitInterfaceInstance(const InstanceSymbol& inst) {
    Sp sp = spanOfSym(inst);
    for (auto* p : inst.body.getPortList()) {
        if (p->kind == SymbolKind::InterfacePort) {
            addError("InterfaceOfInterface",
                     "the interface `" + std::string(inst.body.getDefinition().name) +
                         "` has an interface port `" + std::string(p->name) +
                         "`; an interface that is connected to another interface is not supported",
                     sp);
            continue;
        }
        if (p->kind != SymbolKind::Port) {
            useKind("SymbolKind", toString(p->kind), sp);
            continue;
        }
        auto& q = p->as<PortSymbol>();
        if (!q.internalSymbol) {
            useAttr("port:no symbol", spanOfSym(q));
            continue;
        }
        if (q.direction == ArgumentDirection::Ref) {
            addConstruct("hierarchy", "ref port", spanOfSym(q));
            continue;
        }
        if (q.direction == ArgumentDirection::InOut) {
            addConstruct("interface", "interface inout", spanOfSym(q));
            continue;
        }
        const PortConnection* pc = inst.getPortConnection(q);
        const Expression* x = pc ? pc->getExpression() : nullptr;
        if (!x) continue;
        auto var = varFor(*q.internalSymbol);
        if (!var) continue;
        poison_ = -1;
        uint32_t ext = exprRoot(*x);
        uint32_t in = refNode(*var, sp);
        JsonWriter w;
        w.beginObject();
        w.key("lhs");
        w.u64(q.direction == ArgumentDirection::In ? in : ext);
        w.key("rhs");
        w.u64(q.direction == ArgumentDirection::In ? ext : in);
        putSpan(w, sp);
        w.endObject();
        m_.assigns.push_back(w.take());
    }
    walkMembers(inst.body, "", [&](const Symbol& s, const std::string& prefix) {
        if (s.kind == SymbolKind::Net) return;
        if (s.kind == SymbolKind::Instance && s.as<InstanceSymbol>().isInterface()) {
            // Once for each definition and instance name, an array once for all its elements.
            auto n = instName_.find(&s);
            std::string name = n == instName_.end() ? std::string(s.name) : n->second;
            name = name.substr(0, name.find('['));
            std::string def(inst.body.getDefinition().name);
            if (nestedReported_.insert(def + "|" + name).second)
                addError("InterfaceInInterface",
                         "the interface `" + def + "` has the interface instance `" + name +
                             "`; an interface inside an interface is not supported",
                         spanOfSym(s));
            return;
        }
        emitMember(s, prefix);
        drainSubs();
    });
}

void Emitter::emitLibraryCell(const UninstantiatedDefSymbol& u, const std::string& prefix) {
    Sp sp = spanOfSym(u);
    if (u.isChecker()) {
        addConstruct("verification", "checker instantiation", sp);
        return;
    }
    // A module that the RTL defines and that slang did not instantiate: slang stopped at a
    // limit (the depth of the hierarchy) and has reported the error.
    if (auto* scope = u.getParentScope(); scope && comp_.tryGetDefinition(u.definitionName, *scope).definition)
        return;
    if (!u.paramExpressions.empty()) {
        addError("ParameterOnLibraryCell",
                 "the undefined module `" + std::string(u.definitionName) +
                     "` is a library cell, which has no parameters",
                 sp);
        return;
    }
    auto names = u.getPortNames();
    auto ports = u.getPortConnections();
    // The syntax of the instance: a wildcard connection has no name to send.
    bool wild = false;
    if (auto* syn = u.getSyntax()) {
        for (auto* c : syn->as<syntax::HierarchicalInstanceSyntax>().connections)
            if (c->kind == syntax::SyntaxKind::WildcardPortConnection) wild = true;
    }
    if (wild) {
        addError("WildcardToUndefinedModule",
                 "a `.*` connection to the undefined module `" + std::string(u.definitionName) +
                     "` has no pin names",
                 sp);
        return;
    }
    for (auto n : names) {
        if (n.empty()) {
            addError("PositionalConnectionToUndefinedModule",
                     "a positional connection to the undefined module `" +
                         std::string(u.definitionName) + "` has no pin name; connect by name",
                     sp);
            return;
        }
    }
    std::vector<std::optional<uint32_t>> conns;
    for (size_t i = 0; i < ports.size(); i++) {
        const AssertionExpr* a = ports[i];
        const Expression* e = nullptr;
        if (a->kind == AssertionExprKind::Simple && !a->as<SimpleAssertionExpr>().repetition)
            e = &a->as<SimpleAssertionExpr>().expr;
        if (e && e->kind != ExpressionKind::EmptyArgument && !e->bad()) {
            conns.push_back(exprRoot(*e));
            continue;
        }
        if (e && e->bad()) leaveOut(*e);
        else if (a->bad()) leaveOut(place_);
        conns.push_back(std::nullopt);
    }
    JsonWriter w;
    w.beginObject();
    w.key("name");
    w.str(prefix + escName(u.name));
    w.key("module");
    w.null();
    w.key("library_cell");
    w.str(u.definitionName);
    w.key("conn_names");
    w.beginArray();
    for (auto n : names) w.str(n);
    w.endArray();
    w.key("conns");
    w.beginArray();
    for (auto& c : conns) {
        if (c) w.u64(*c);
        else w.null();
    }
    w.endArray();
    putSpan(w, sp);
    w.endObject();
    m_.insts.push_back(w.take());
}

void Emitter::emitMember(const Symbol& s, const std::string& prefix) {
    Sp sp = spanOfSym(s);
    auto* syntax = s.getSyntax();
    PlaceGuard at(place_, syntax ? syntax->sourceRange() : SourceRange(s.location, s.location));
    switch (s.kind) {
    case SymbolKind::UninstantiatedDef: emitLibraryCell(s.as<UninstantiatedDefSymbol>(), prefix); return;
    case SymbolKind::Variable:
    case SymbolKind::Net:  // registered before
    case SymbolKind::MultiPort: return;  // a record of the module, not of the member
    case SymbolKind::ContinuousAssign: {
        auto& c = s.as<ContinuousAssignSymbol>();
        const Expression& a = c.getAssignment();
        if (c.getDelay()) useAttr("delay:assignment", sp);
        auto [s0, s1] = c.getDriveStrength();
        auto strength = [&](const char* side, std::optional<DriveStrength> d) {
            if (!d) return;
            const char* name = "strong";
            switch (*d) {
            case DriveStrength::Supply: name = "supply"; break;
            case DriveStrength::Strong: name = "strong"; break;
            case DriveStrength::Pull: name = "pull"; break;
            case DriveStrength::Weak: name = "weak"; break;
            case DriveStrength::HighZ: name = "highz"; break;
            }
            useAttr(std::string(side) + ":" + name, sp);
        };
        strength("drive0", s0);
        strength("drive1", s1);
        if (a.kind != ExpressionKind::Assignment) {
            leaveOut(a);
            return;
        }
        auto& as = a.as<AssignmentExpression>();
        warnTwoStateAssign(as);
        poison_ = -1;
        uint32_t lhs = exprLhs(as.left());
        uint32_t rhs = assignRhs(as.left(), as.right());
        poison_ = -1;
        JsonWriter w;
        w.beginObject();
        w.key("lhs");
        w.u64(lhs);
        w.key("rhs");
        w.u64(rhs);
        putSpan(w, spanOf(a.sourceRange));
        w.endObject();
        m_.assigns.push_back(w.take());
        return;
    }
    case SymbolKind::ProceduralBlock: emitProc(s.as<ProceduralBlockSymbol>()); return;
    case SymbolKind::Instance: {
        auto& i = s.as<InstanceSymbol>();
        if (i.isModule()) {
            emitInstance(i, prefix);
        } else if (i.isInterface()) {
            emitInterfaceInstance(i);
        } else {
            addConstruct("hierarchy", "program", sp);
        }
        return;
    }
    case SymbolKind::Modport: return;  // the signals of a modport cross a port, see `ifacePorts`
    case SymbolKind::Subroutine: {
        // A subroutine is sent when a call reaches it, and a declaration that nothing calls is
        // nothing to lower. A DPI import is foreign code, so it has its record either way.
        auto& sub = s.as<SubroutineSymbol>();
        if (sub.flags.has(MethodFlags::DPIImport)) dpiRecord(sub, sp);
        return;
    }
    default: break;
    }
    const KindRow* row = findKind("SymbolKind", toString(s.kind));
    if (!row) missingKind("SymbolKind", toString(s.kind));
    if (!row->yes) addConstruct(row->context, row->name, sp);
}

std::string Emitter::emitModule(uint32_t index) {
    const InstanceBodySymbol& body = *shapes_[index].body;
    m_ = Mod();
    ctx_.emplace(body, LookupLocation::max);
    poison_ = -1;
    Sp modSpan = body.getDefinition().getSyntax() ? spanOf(body.getDefinition().getSyntax()->sourceRange())
                                                  : spanOfSym(body.getDefinition());

    // The signals of the interface ports are variables of the module, registered first: an
    // initial value or a net declaration assignment may read them.
    auto ifaces = ifacePorts(body, nullptr, true);
    for (auto& [port, members] : ifaces) {
        for (auto& m : members) {
            uint32_t idx = registerVar(*m.sym, m.name, true, /* bindSym */ false);
            m_.ifaceVarOf[{port, m.sym}] = idx;
        }
    }

    // Module-level nets and variables first, so no node is emitted while one is registered.
    // The interface instances of the module hold variables and nets too: they are variables
    // of the module, named after the instance.
    std::vector<const Symbol*> declared;
    auto declare = [&](const Symbol& s, const std::string& name) {
        registerVar(s, name, true);
        declared.push_back(&s);
    };
    warnGenerateConditions(body);
    warnTwoStateScope(body);
    if (!twoStateUnitsDone_) {
        twoStateUnitsDone_ = true;
        for (auto* p : comp_.getPackages()) warnTwoStateScope(*p);
        for (auto* u : comp_.getCompilationUnits()) warnTwoStateScope(*u);
    }
    walkMembers(body, "", [&](const Symbol& s, const std::string& prefix) {
        if (s.kind == SymbolKind::Variable || s.kind == SymbolKind::Net) {
            declare(s, prefix + escName(s.name));
        } else if (s.kind == SymbolKind::Instance && s.as<InstanceSymbol>().isInterface()) {
            auto& i = s.as<InstanceSymbol>();
            auto n = instEsc_.find(&i);
            std::string full = prefix + (n == instEsc_.end() ? escName(i.name) : n->second);
            m_.ifaceBodyName[&i.body] = full;
            walkMembers(i.body, "", [&](const Symbol& t, const std::string& inner) {
                if (t.kind == SymbolKind::Variable || t.kind == SymbolKind::Net) {
                    declare(t, full + "." + inner + escName(t.name));
                } else if (t.kind == SymbolKind::Instance && t.as<InstanceSymbol>().isInterface()) {
                    m_.badNested.insert(&t);
                    if (auto* sc = t.getParentScope(); sc && sc->asSymbol().kind == SymbolKind::InstanceArray)
                        m_.badNested.insert(&sc->asSymbol());
                }
            });
        }
    });
    for (auto* s : declared) {
        if (m_.unsupSym.count(s)) continue;
        // A net declaration assignment is the `init` of the net.
        const Expression* init = s->kind == SymbolKind::Variable ? s->as<VariableSymbol>().getInitializer()
                                                                : s->as<NetSymbol>().getInitializer();
        if (init) {
            m_.vars[m_.varOf.at(s)].init = exprRoot(*init);
        } else if (s->kind == SymbolKind::Variable) {
            // A variable of a struct type with member initial assignments starts with them
            // (IEEE 1800-2023 7.2.2). The value of an input port comes from outside.
            auto& v = s->as<VariableSymbol>();
            bool input = false;
            for (auto* b = v.getFirstPortBackref(); b; b = b->getNextBackreference())
                if (b->port->direction == ArgumentDirection::In) input = true;
            if (!input) {
                if (auto t = typeInit(v.getType(), spanOfSym(*s))) m_.vars[m_.varOf.at(s)].init = *t;
            }
        }
    }
    drainSubs();

    // Ports.
    {
        auto entries = portEntries(body, modSpan, true);
        auto addPort = [&](const std::string& name, ArgumentDirection dir, uint32_t v) {
            JsonWriter w;
            w.beginObject();
            w.key("name");
            w.str(name);
            w.key("dir");
            w.str(dirName(dir));
            w.key("var");
            w.u64(v);
            w.endObject();
            m_.ports.push_back(w.take());
        };
        for (auto& e : entries) {
            if (e.port) {
                auto* p = e.port;
                Sp ps = spanOfSym(*p);
                if (p->direction == ArgumentDirection::Ref) addConstruct("hierarchy", "ref port", ps);
                varFor(*p->internalSymbol);
                // Escaped like the names of the flattened ports, so the port named `\p.v ` and the signal `v` of
                // the interface port `p` are two names.
                addPort(escName(p->name), p->direction, m_.varOf.at(p->internalSymbol));
                continue;
            }
            for (auto& [port, members] : ifaces) {
                if (port != e.iface) continue;
                for (auto& m : members) addPort(m.name, m.dir, m_.ifaceVarOf.at({port, m.sym}));
            }
        }
    }

    walkMembers(body, "", [&](const Symbol& s, const std::string& prefix) {
        if (s.kind == SymbolKind::Net) return;
        emitMember(s, prefix);
        drainSubs();
    });
    drainSubs();

    // Assemble.
    JsonWriter w;
    w.beginObject();
    w.key("def");
    w.str(body.getDefinition().name);
    w.key("params");
    w.beginArray();
    for (auto* p : body.getParameters()) {
        if (p->isLocalParam()) continue;
        std::string value;
        if (p->symbol.kind == SymbolKind::Parameter)
            value = p->symbol.as<ParameterSymbol>().getValue().toString();
        else if (p->symbol.kind == SymbolKind::TypeParameter)
            value = p->symbol.as<TypeParameterSymbol>().targetType.getType().toString();
        w.beginObject();
        w.key("name");
        w.str(p->symbol.name);
        w.key("value");
        w.str(value);
        w.endObject();
    }
    w.endArray();
    putSpan(w, modSpan);
    w.key("ports");
    w.beginArray();
    for (auto& p : m_.ports) w.raw(p);
    w.endArray();
    w.key("vars");
    w.beginArray();
    for (auto& v : m_.vars) {
        w.beginObject();
        w.key("name");
        w.str(v.name);
        w.key("kind");
        w.str(v.kind);
        w.key("ty");
        w.u64(v.ty);
        putOpt(w, "init", v.init);
        if (v.keep) {
            w.key("keep");
            w.boolean(true);
        }
        putSpan(w, v.span);
        w.endObject();
    }
    w.endArray();
    auto list = [&](const char* key, const std::vector<std::string>& v) {
        w.key(key);
        w.beginArray();
        for (auto& j : v) w.raw(j);
        w.endArray();
    };
    w.key("exprs");
    w.beginArray();
    for (auto& e : m_.exprs) w.raw(e.json);
    w.endArray();
    list("stmts", m_.stmts);
    list("assigns", m_.assigns);
    list("procs", m_.procs);
    list("insts", m_.insts);
    list("subs", m_.subs);
    w.endObject();
    return w.take();
}

// ---------------------------------------------------------------------------------------
// Diagnostics and assembly

void Emitter::collectDiags() {
    DiagnosticEngine engine(sm_);
    // The severities of `--compat=vcs` of the slang driver; the default mode keeps the table
    // of slang as it is.
    if (compatVcs_) {
        slang::driver::CompatSettings compat;
        compat.setMode(slang::driver::CompatMode::Vcs);
        compat.configureDiagnostics(engine);
    }
    std::vector<D>& out = diags_;
    for (auto& d : comp_.getAllDiagnostics()) {
        DiagnosticSeverity sev = engine.getSeverity(d.code, d.location);
        if (sev == DiagnosticSeverity::Ignored) continue;
        if (d.code == diag::CouldNotOpenIncludeFile &&
            std::find(suppressed_.begin(), suppressed_.end(), d.location) != suppressed_.end())
            continue;
        D x;
        x.sev = sev == DiagnosticSeverity::Note ? "note"
                : sev == DiagnosticSeverity::Warning ? "warning"
                                                     : "error";
        // A name declared twice in one scope (`reg v; wire v;`) would give two variables of one
        // name, so it is an error here whatever slang's severity is.
        if (d.code == diag::Redefinition || d.code == diag::RedefinitionDifferentType)
            x.sev = "error";
        // slang makes a select against the declared direction an invalid expression and only
        // warns, so the statement that holds it would be dropped. slang raises nothing in a
        // branch that is never evaluated.
        if (d.code == diag::RangeSelectReversed) x.sev = "error";
        x.name = std::string(toString(d.code));
        x.msg = engine.formatMessage(d);
        if (d.location.valid()) {
            SourceRange r = d.ranges.empty() ? SourceRange(d.location, d.location) : d.ranges[0];
            Sp sp = spanOf(SourceRange(d.location, r.end().valid() ? r.end() : d.location));
            SourceLocation o = sm_.getFullyOriginalLoc(d.location);
            if (files_.byBuffer.count(o.buffer().getId())) {
                x.hasSpan = true;
                x.file = sp.file;
                x.start = sp.start;
                x.end = sp.end;
            }
        }
        out.push_back(std::move(x));
    }
    size_t errors = 0;
    for (auto& d : out) errors += d.sev == "error";
    for (auto& w : extra_) {
        D x;
        x.sev = w.sev;
        x.name = w.name;
        x.msg = w.msg;
        x.hasSpan = w.hasSpan;
        x.file = w.file;
        x.start = w.start;
        x.end = w.end;
        out.push_back(std::move(x));
    }
    // slang stops walking the design at its error limit, so later errors are never found.
    // The list says so as its last entry.
    if (comp_.hasFatalErrors()) {
        D x;
        x.sev = "error";
        if (errorLimit_ != 0 && errors >= errorLimit_) {
            x.name = "ErrorLimitReached";
            x.msg = "slang stopped at the error limit of " + std::to_string(errorLimit_) +
                    " errors; the list is cut and later errors are not shown";
        } else {
            x.name = "ElaborationStopped";
            x.msg = "slang stopped before it visited the whole design; later errors are not shown";
        }
        cut_ = std::move(x);
    }
}

bool Emitter::anyError() const {
    for (auto& d : diags_)
        if (d.sev == "error") return true;
    return false;
}

void Emitter::addError(const char* name, std::string msg, const Sp& sp) {
    D x;
    x.sev = "error";
    x.name = name;
    x.msg = std::move(msg);
    x.hasSpan = true;
    x.file = sp.file;
    x.start = sp.start;
    x.end = sp.end;
    diags_.push_back(std::move(x));
}

namespace {
// The innermost invalid nodes of a tree. An invalid node has no place of its own; its place is
// the one of the node that it wraps, or of the nearest one around it.
struct InvalidNodes
    : ASTVisitor<InvalidNodes, VisitFlags::Statements | VisitFlags::Expressions | VisitFlags::Bad> {
    std::vector<SourceRange> found;
    SourceRange around;

    void handle(const InvalidExpression& e) { inside(e.child); }
    void handle(const InvalidStatement& s) { inside(s.child); }

private:
    template <typename T>
    void inside(const T* child) {
        SourceRange saved = around;
        size_t before = found.size();
        if (child) {
            if (child->sourceRange.start().valid()) around = child->sourceRange;
            child->visit(*this);
        }
        if (found.size() == before) found.push_back(around);
        around = saved;
    }
};
} // namespace

void Emitter::leaveOut(SourceRange r) {
    Sp sp = spanOf(r.start().valid() ? r : place_);
    leftOut_.emplace(sp.file, sp.start, sp.end);
}

void Emitter::leaveOut(const Expression& e) {
    InvalidNodes n;
    n.around = e.sourceRange;
    e.visit(n);
    // The type of the node is the error, not a node of it.
    if (n.found.empty()) n.found.push_back(e.sourceRange);
    for (auto& r : n.found) leaveOut(r);
}

void Emitter::leaveOut(const Statement& s) {
    InvalidNodes n;
    n.around = s.sourceRange;
    s.visit(n);
    for (auto& r : n.found) leaveOut(r);
}

// slang marks a node invalid after an error, which the exchange then holds and which refuses the
// design. Where it gives no error (a warning, or nothing), the logic would be missing without a
// word, so each place is an error of the worker.
void Emitter::reportLeftOut() {
    if (cut_ || anyError()) return;
    for (auto& [file, start, end] : leftOut_) {
        Sp sp;
        sp.file = file;
        sp.start = start;
        sp.end = end;
        addError("InvalidWithoutError",
                 "slang marks this part of the design invalid and gives no error for it, so its "
                 "logic would be missing",
                 sp);
    }
}

void Emitter::addWarning(const char* name, std::string msg, const Sp& sp) {
    if (!warned_.emplace(sp.file, sp.start, sp.end, msg).second) return;
    D x;
    x.sev = "warning";
    x.name = name;
    x.msg = std::move(msg);
    x.hasSpan = true;
    x.file = sp.file;
    x.start = sp.start;
    x.end = sp.end;
    diags_.push_back(std::move(x));
}

static std::string trimmedText(const Expression& e) {
    std::string text;
    if (e.syntax) text = e.syntax->toString();
    auto b = text.find_first_not_of(" \t\r\n");
    auto t = text.find_last_not_of(" \t\r\n");
    return b == std::string::npos ? std::string() : text.substr(b, t - b + 1);
}

namespace {
// The constant parts of an expression that have an x or z bit and reach it. A constant
// subexpression is judged by its own value (so `P[3]`, `P === 1'bx` and `1'b0 && P` are known
// values). Where only the truth of a value matters (the condition and the operands of a logical
// operator) a known 1 bit makes it true. The z and x bits of the right side of a wildcard
// comparison and of the set of `inside` are wildcards (IEEE 1800-2023 11.4.6, 11.4.13).
struct UnknownReads : ASTVisitor<UnknownReads, VisitFlags::Expressions> {
    struct Hit {
        const Expression* e;
        SVInt v;
    };
    std::function<std::optional<SVInt>(const Expression&)> eval;
    std::vector<Hit> hits;
    bool truth = true;

    bool judge(const Expression& e) {
        auto v = eval(e);
        if (!v) return false;
        if (v->hasUnknown() && (!truth || v->reductionOr().isUnknown())) hits.push_back({&e, *v});
        return true;
    }
    template <typename T>
    void handle(const T& t) {
        if constexpr (std::is_base_of_v<Expression, T>) {
            if (judge(t)) return;
            bool saved = truth;
            truth = false;
            this->visitDefault(t);
            truth = saved;
        } else {
            this->visitDefault(t);
        }
    }
    void handle(const ConversionExpression& e) {
        if (judge(e)) return;
        e.operand().visit(*this);
    }
    void handle(const UnaryExpression& e) {
        if (judge(e)) return;
        bool saved = truth;
        truth = e.op == UnaryOperator::LogicalNot;
        e.operand().visit(*this);
        truth = saved;
    }
    void handle(const InsideExpression& e) {
        if (judge(e)) return;
        bool saved = truth;
        truth = false;
        e.left().visit(*this);
        truth = saved;
    }
    void handle(const BinaryExpression& e) {
        if (judge(e)) return;
        bool saved = truth;
        truth = e.op == BinaryOperator::LogicalAnd || e.op == BinaryOperator::LogicalOr ||
                e.op == BinaryOperator::LogicalImplication ||
                e.op == BinaryOperator::LogicalEquivalence;
        e.left().visit(*this);
        if (e.op != BinaryOperator::WildcardEquality && e.op != BinaryOperator::WildcardInequality)
            e.right().visit(*this);
        truth = saved;
    }
};

// The conversions to a two-state type of a constant with x or z bits (IEEE 1800-2023 6.11.2).
struct TwoStateConversions : ASTVisitor<TwoStateConversions, VisitFlags::Expressions> {
    struct Hit {
        const ConversionExpression* c;
        SVInt v;
    };
    std::function<std::optional<SVInt>(const Expression&)> eval;
    std::vector<Hit> hits;
    std::vector<const AssignmentExpression*> assigns;
    void handle(const AssignmentExpression& a) {
        assigns.push_back(&a);
        visitDefault(a);
    }
    void handle(const ConversionExpression& c) {
        const Type& t = c.type->getCanonicalType();
        const Expression& o = c.operand();
        if (t.isIntegral() && !t.isFourState() && o.type->isIntegral() && o.type->isFourState()) {
            if (auto v = eval(o)) {
                if (v->hasUnknown()) {
                    hits.push_back({&c, *v});
                    return;
                }
            }
        }
        visitDefault(c);
    }
};
} // namespace

std::optional<SVInt> Emitter::evalIn(const Scope& scope, const Expression& e) {
    if (!e.type->isIntegral()) return std::nullopt;
    ASTContext c(scope, LookupLocation::max);
    EvalContext ec(c);
    ConstantValue cv = e.eval(ec);
    if (!cv.isInteger()) return std::nullopt;
    return cv.integer();
}

void Emitter::warnUnknownConditions(const std::vector<const Expression*>& conds, const char* what,
                                    bool generate) {
    const char* clause = generate ? "27.5" : "12.4";
    struct Leaf {
        const Expression* e;
        std::optional<SVInt> v;
    };
    std::vector<Leaf> leaves;
    for (auto* c : conds) {
        std::optional<SVInt> v;
        if (c->type->isIntegral() && (generate || constTree(*c))) v = tryEval(*c);
        // The conditions of `&&&` join as a logical and: a known 0 decides it.
        if (v) {
            auto r = v->reductionOr();
            if (!r.isUnknown() && !bool(r)) return;
        }
        leaves.push_back({c, std::move(v)});
    }
    bool allConst = true;
    for (auto& l : leaves) allConst &= l.v.has_value();
    // The truth of a value is the reduction or of its bits: a known 1 bit makes it true, so
    // only a value with no known 1 bit and an x or z bit is unknown. When every operand is a
    // constant the condition is decided: the else branch is taken.
    if (allConst) {
        for (auto& l : leaves) {
            if (!l.v->hasUnknown() || !l.v->reductionOr().isUnknown()) continue;
            std::string text = trimmedText(*l.e);
            const Expression* inner = l.e;
            while (inner->kind == ExpressionKind::Conversion)
                inner = &inner->as<ConversionExpression>().operand();
            std::string subject = "the condition `" + text + "`";
            if (inner->kind == ExpressionKind::NamedValue &&
                inner->as<NamedValueExpression>().symbol.kind == SymbolKind::Parameter)
                subject = "the parameter `" + text + "`";
            addWarning("UnknownCondition",
                       subject + " of this " + what + " is " + l.v->toString(LiteralBase::Binary) +
                           ", an unknown value, so the condition is false and the else branch is "
                           "taken (IEEE 1800-2023 " + clause + ")",
                       spanOf(l.e->sourceRange));
            return;
        }
        return;
    }
    // Some operand is not a constant: the condition is not decided, the lowering keeps it as
    // logic and an unknown constant part of it is a don't-care.
    for (auto& l : leaves) {
        UnknownReads ur;
        ur.eval = [&](const Expression& e) -> std::optional<SVInt> {
            if (!e.type->isIntegral() || !constTree(e)) return std::nullopt;
            return tryEval(e);
        };
        l.e->visit(ur);
        for (auto& h : ur.hits) {
            const Expression* n = h.e;
            while (n->kind == ExpressionKind::Conversion &&
                   n->as<ConversionExpression>().isImplicit())
                n = &n->as<ConversionExpression>().operand();
            bool param = n->kind == ExpressionKind::NamedValue &&
                         n->as<NamedValueExpression>().symbol.kind == SymbolKind::Parameter;
            addWarning("UnknownCondition",
                       "the condition `" + trimmedText(*l.e) + "` of this " + what + " reads the " +
                           (param ? "parameter `" : "value `") + trimmedText(*n) + "` = " +
                           h.v.toString(LiteralBase::Binary) +
                           ", an unknown value; an unknown condition is false (IEEE 1800-2023 " +
                           clause + "), so the branch is taken only where the condition is a known 1",
                       spanOf(l.e->sourceRange));
        }
    }
}

void Emitter::warnGenerateConditions(const Scope& scope) {
    // The branches of one construct share a construct index. A condition after a branch that
    // is instantiated (`else if`) is never evaluated.
    std::set<uint32_t> decided;
    for (auto& m : scope.members()) {
        if (m.kind == SymbolKind::GenerateBlock) {
            auto& g = m.as<GenerateBlockSymbol>();
            if (g.branchKind == GenerateBranchKind::IfTrue && g.conditionExpression &&
                !decided.count(g.constructIndex))
                warnUnknownConditions({g.conditionExpression}, "generate `if`", true);
            // A branch that is not taken has no members, and one that is taken is walked.
            if (!g.isUninstantiated) {
                decided.insert(g.constructIndex);
                warnGenerateConditions(g);
            }
        } else if (m.kind == SymbolKind::GenerateBlockArray) {
            for (auto* g : m.as<GenerateBlockArraySymbol>().entries)
                if (!g->isUninstantiated) warnGenerateConditions(*g);
        }
    }
}

// IEEE 1800-2023 6.11.2: a value with x or z bits that is converted to a two-state type has
// 0 for those bits. `init` is the value that the object takes; the conversions around it are
// looked through.
void Emitter::warnTwoStateValue(const Type& target, const Expression& init, const Scope& scope,
                                const std::string& subject) {
    const Type& t = target.getCanonicalType();
    if (!t.isIntegral() || t.isFourState()) return;
    const Expression* in = &init;
    while (in->kind == ExpressionKind::Conversion)
        in = &in->as<ConversionExpression>().operand();
    if (!in->type->isIntegral() || !in->type->isFourState() || !constTree(*in)) return;
    auto v = evalIn(scope, *in);
    if (!v || !v->hasUnknown()) return;
    Sp sp = spanOf(in->sourceRange);
    twoStateSeen_.emplace(sp.file, sp.start, sp.end);
    addWarning("UnknownToTwoState",
               subject + " takes the unknown value " + v->toString(LiteralBase::Binary) +
                   "; its unknown bits become 0 (IEEE 1800-2023 6.11.2)",
               sp);
}

// A conversion to a two-state type inside an expression: an explicit cast, a port connection,
// the argument of a call, a returned value. A value that a declaration or an assignment
// converts is reported there with its object.
void Emitter::warnTwoStateConversions(const Expression& e) {
    if (!ctx_) return;
    TwoStateConversions tc;
    tc.eval = [&](const Expression& x) -> std::optional<SVInt> {
        if (!x.type->isIntegral() || !constTree(x)) return std::nullopt;
        return tryEval(x);
    };
    e.visit(tc);
    // An assignment reports its own target first; the conversion of its value is then seen.
    for (auto* a : tc.assigns)
        if (!a->isLValueArg()) warnTwoStateAssign(*a);
    for (auto& h : tc.hits) {
        Sp sp = spanOf(h.c->operand().sourceRange);
        if (!twoStateSeen_.emplace(sp.file, sp.start, sp.end).second) continue;
        addWarning("UnknownToTwoState",
                   "the " + std::string(h.c->isImplicit() ? "implicit" : "explicit") +
                       " conversion of `" + trimmedText(h.c->operand()) + "` to the two-state type `" +
                       h.c->type->toString() + "` takes the unknown value " +
                       h.v.toString(LiteralBase::Binary) +
                       "; its unknown bits become 0 (IEEE 1800-2023 6.11.2)",
                   sp);
    }
}

void Emitter::warnTwoStateAssign(const AssignmentExpression& a) {
    if (a.isCompound() || !ctx_) return;
    warnTwoStateValue(*a.left().type, a.right(), *ctx_->scope,
                      "the assignment to the two-state `" + trimmedText(a.left()) + "`");
}

// A time literal in the initial value of a parameter. Slang folds it into the value of the
// parameter, so no expression of the exchange holds it, yet its value depends on the time scale
// (`10ns` is 10 in 1ns, 10000 in 1ps), which sc sets only to meet the rule that all design
// elements have one. It is the same construct as a time literal in logic, a record of the
// expression table.
namespace {
struct TimeLiteralFinder : ASTVisitor<TimeLiteralFinder, VisitFlags::Expressions> {
    std::vector<SourceRange> hits;
    void handle(const TimeLiteral& t) { hits.push_back(t.sourceRange); }
};
} // namespace

void Emitter::warnTwoStateScope(const Scope& scope) {
    auto kind = scope.asSymbol().kind;
    bool design = kind != SymbolKind::Package && kind != SymbolKind::CompilationUnit;
    for (auto& m : scope.members()) {
        if (m.kind == SymbolKind::Parameter) {
            auto& p = m.as<ParameterSymbol>();
            if (design && p.getInitializer()) {
                TimeLiteralFinder f;
                p.getInitializer()->visit(f);
                for (auto& r : f.hits) useKind("ExpressionKind", "TimeLiteral", spanOf(r));
            }
            if (auto* i = p.getInitializer())
                warnTwoStateValue(p.getType(), *i, scope,
                                  std::string("the two-state ") +
                                      (p.isOverridden() ? "overridden parameter `" : "parameter `") +
                                      std::string(p.name) + "`");
        } else if (m.kind == SymbolKind::Variable) {
            auto& v = m.as<VariableSymbol>();
            if (auto* i = v.getInitializer())
                warnTwoStateValue(v.getType(), *i, scope,
                                  "the two-state variable `" + std::string(v.name) + "`");
        } else if (m.kind == SymbolKind::GenerateBlock) {
            auto& g = m.as<GenerateBlockSymbol>();
            if (!g.isUninstantiated) warnTwoStateScope(g);
        } else if (m.kind == SymbolKind::GenerateBlockArray) {
            for (auto* g : m.as<GenerateBlockArraySymbol>().entries)
                if (!g->isUninstantiated) warnTwoStateScope(*g);
        }
    }
}

std::string Emitter::diagsJson() {
    std::vector<D>& out = diags_;
    std::sort(out.begin(), out.end(), [](const D& a, const D& b) {
        return std::tie(a.file, a.start, a.end, a.name, a.msg) <
               std::tie(b.file, b.start, b.end, b.name, b.msg);
    });
    if (cut_) out.push_back(*cut_);
    JsonWriter w;
    w.beginArray();
    for (auto& d : out) {
        w.beginObject();
        w.key("severity");
        w.str(d.sev);
        w.key("name");
        w.str(d.name);
        w.key("msg");
        w.str(d.msg);
        w.key("span");
        if (d.hasSpan) {
            w.beginObject();
            w.key("file");
            w.u64(static_cast<uint64_t>(d.file));
            w.key("start");
            w.u64(d.start);
            w.key("end");
            w.u64(d.end);
            w.endObject();
        } else {
            w.null();
        }
        w.endObject();
    }
    w.endArray();
    return w.take();
}

std::string Emitter::run() {
    // Elaborate everything before reading the tree.
    collectDiags();
    collectShapes();
    std::vector<std::string> modules;
    for (uint32_t i = 0; i < shapes_.size(); i++) modules.push_back(emitModule(i));
    // An export is foreign code too, whatever calls it.
    for (auto& x : comp_.getDPIExports())
        if (x.subroutine) dpiRecord(*x.subroutine, x.syntax ? spanOf(x.syntax->sourceRange()) : Sp{}, true);
    reportLeftOut();
    std::string diags = diagsJson();

    JsonWriter w;
    w.beginObject();
    w.key("format");
    w.str("sc-slang-exchange");
    w.key("version");
    w.u64(1);
    w.key("slang");
    w.str(version_);
    w.key("files");
    w.beginArray();
    for (auto& p : files_.paths) {
        w.beginObject();
        w.key("path");
        w.str(p);
        w.endObject();
    }
    w.endArray();
    w.key("diags");
    w.raw(diags);
    w.key("constructs");
    w.beginArray();
    for (auto& c : constructs_) w.raw(c);
    w.endArray();
    w.key("types");
    w.beginArray();
    for (auto& t : types_) w.raw(t);
    w.endArray();
    w.key("modules");
    w.beginArray();
    for (auto& m : modules) w.raw(m);
    w.endArray();
    w.key("top");
    w.beginArray();
    for (auto t : tops_) w.u64(t);
    w.endArray();
    w.endObject();
    return w.take();
}

}  // namespace

std::string emitExchange(Compilation& compilation, SourceManager& sm, const FileTable& files,
                         std::string_view version, uint32_t errorLimit, bool compatVcs,
                         const std::vector<WorkerDiag>& extra,
                         const std::vector<SourceLocation>& suppressed) {
    Emitter e(compilation, sm, files, version, errorLimit, compatVcs, extra, suppressed);
    return e.run();
}

}  // namespace sc
