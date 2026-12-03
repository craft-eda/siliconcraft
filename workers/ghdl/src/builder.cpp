#include "builder.h"
#include "json.h"

#include <algorithm>
#include <array>
#include <cstdint>
#include <cstdio>
#include <limits>
#include <map>
#include <optional>
#include <string>
#include <string_view>
#include <utility>
#include <vector>

namespace sc {

namespace {

constexpr uint32_t kNullIdx = std::numeric_limits<uint32_t>::max();

const char* severityStr(int s) {
    switch (s) {
    case 0: return "error";
    case 1: return "warning";
    default: return "note";
    }
}

const char* dirStr(int d) {
    switch (d) {
    case 0: return "in";
    case 1: return "out";
    default: return "in_out";
    }
}

const char* varKindStr(int k) {
    switch (k) {
    case 0: return "wire";
    case 1: return "tri";
    case 2: return "uwire";
    case 3: return "variable";
    default: return "local";
    }
}

const char* procKindStr(int k) {
    switch (k) {
    case 0: return "always_comb";
    case 1: return "always_ff";
    case 2: return "always_latch";
    default: return "always";
    }
}

const char* edgeStr(int e) {
    switch (e) {
    case 0: return "pos";
    case 1: return "neg";
    default: return "any";
    }
}

const char* unaryStr(int op) {
    static constexpr const char* kOps[] = {
        "plus", "neg", "not", "and_r", "or_r", "xor_r", "nand_r", "nor_r", "xnor_r", "lnot"
    };
    return (op >= 0 && op < 10) ? kOps[op] : "not";
}

const char* binStr(int op) {
    static constexpr const char* kOps[] = {
        "add", "sub", "mul", "div", "mod", "pow",
        "and", "or", "xor", "xnor",
        "eq", "ne", "ceq", "cne", "weq", "wne",
        "lt", "le", "gt", "ge",
        "land", "lor", "limp", "leqv",
        "shl", "shr", "ashl", "ashr"
    };
    return (op >= 0 && op < 28) ? kOps[op] : "add";
}

const char* checkStr(int c) {
    switch (c) {
    case 1: return "unique";
    case 2: return "unique0";
    case 3: return "priority";
    default: return "none";
    }
}

const char* caseKindStr(int k) {
    switch (k) {
    case 1: return "casez";
    case 2: return "casex";
    case 3: return "inside";
    default: return "case";
    }
}

std::string normHex(std::string_view s) {
    std::string out;
    out.reserve(s.size());
    for (char c : s) {
        if (c >= 'A' && c <= 'F') out.push_back(static_cast<char>(c - 'A' + 'a'));
        else if ((c >= '0' && c <= '9') || (c >= 'a' && c <= 'f')) out.push_back(c);
    }
    size_t i = 0;
    while (i + 1 < out.size() && out[i] == '0') i++;
    if (out.empty()) return "0";
    return out.substr(i);
}

std::string u64ToHex(uint64_t v) {
    if (v == 0) return "0";
    char buf[20];
    std::snprintf(buf, sizeof(buf), "%llx", static_cast<unsigned long long>(v));
    return std::string(buf);
}

void writeSpan(JsonWriter& w, ScSpan s) {
    w.beginObject();
    w.key("file"); w.u64(s.file);
    w.key("start"); w.u64(s.start);
    w.key("end"); w.u64(s.end);
    w.endObject();
}

struct TypeRec {
    int kind = 0; // 0=bits, 1=array, 2=struct
    uint32_t width = 1;
    bool isSigned = false;
    bool fourState = false;
    std::vector<std::array<int32_t, 2>> packed;
    uint32_t elem = 0;
    int32_t left = 0;
    int32_t right = 0;
    std::vector<std::pair<std::string, uint32_t>> fields;
    std::string json;
};

struct DiagRec {
    int severity;
    std::string name;
    std::string msg;
    bool hasSpan;
    ScSpan span;
};

struct ConstructRec {
    std::string ctx;
    std::string name;
    ScSpan span;
};

struct VarRec {
    std::string name;
    int kind;
    uint32_t ty;
    uint32_t init;
    bool keep;
    ScSpan span;
};

struct PortRec {
    std::string name;
    int dir;
    uint32_t var;
};

struct AssignRec {
    uint32_t lhs;
    uint32_t rhs;
    ScSpan span;
};

struct ProcRec {
    int kind;
    int timingKind;
    std::vector<std::pair<int, uint32_t>> events;
    uint32_t body;
    ScSpan span;
};

struct InstRec {
    std::string name;
    uint32_t calleeMod;
    std::string libCell;
    std::vector<std::string> connNames;
    std::vector<uint32_t> conns;
    ScSpan span;
};

struct SubRec {
    std::string name;
    uint32_t ret;
    std::vector<std::pair<int, uint32_t>> args;
    uint32_t body;
    ScSpan span;
};

struct CaseItemRec {
    std::vector<uint32_t> matches;
    std::vector<std::pair<uint32_t, uint32_t>> ranges;
    uint32_t body;
};

struct PendingCase {
    int kind;
    int check;
    uint32_t sel;
    ScSpan span;
    std::vector<CaseItemRec> items;
    uint32_t defaultStmt = kNullIdx;
};

struct ModuleRec {
    std::string def;
    std::vector<std::pair<std::string, std::string>> params;
    ScSpan span{};
    std::vector<PortRec> ports;
    std::vector<VarRec> vars;
    std::vector<std::string> exprs;
    std::vector<uint32_t> exprTys;
    std::vector<std::string> stmts;
    std::vector<AssignRec> assigns;
    std::vector<ProcRec> procs;
    std::vector<InstRec> insts;
    std::vector<SubRec> subs;
};

} // namespace

struct ExchangeBuilder {
    std::string version;
    std::vector<std::string> files;
    std::vector<DiagRec> diags;
    std::vector<ConstructRec> constructs;
    std::vector<TypeRec> types;
    std::map<std::string, uint32_t> typeDedup;
    std::vector<std::vector<std::pair<std::string, uint32_t>>> pendingStructs;
    std::vector<PendingCase> pendingCases;
    std::vector<ModuleRec> modules;
    std::vector<uint32_t> tops;
    std::optional<ModuleRec> cur;

    uint32_t internType(TypeRec rec) {
        auto it = typeDedup.find(rec.json);
        if (it != typeDedup.end()) return it->second;
        uint32_t idx = static_cast<uint32_t>(types.size());
        typeDedup.emplace(rec.json, idx);
        types.push_back(std::move(rec));
        return idx;
    }

    uint32_t pushExpr(std::string json, uint32_t ty) {
        uint32_t idx = static_cast<uint32_t>(cur->exprs.size());
        cur->exprs.push_back(std::move(json));
        cur->exprTys.push_back(ty);
        return idx;
    }

    uint32_t pushStmt(std::string json) {
        uint32_t idx = static_cast<uint32_t>(cur->stmts.size());
        cur->stmts.push_back(std::move(json));
        return idx;
    }
};

ExchangeBuilder* createBuilder(std::string workerVersion) {
    auto* b = new ExchangeBuilder();
    b->version = std::move(workerVersion);
    return b;
}

void destroyBuilder(ExchangeBuilder* b) {
    delete b;
}

std::string finishBuilderJson(ExchangeBuilder* b) {
    JsonWriter w;
    w.beginObject();
    w.key("format"); w.str("sc-slang-exchange");
    w.key("version"); w.u64(1);
    w.key("slang"); w.str(b->version);

    w.key("files");
    w.beginArray();
    for (const auto& f : b->files) {
        w.beginObject();
        w.key("path"); w.str(f);
        w.endObject();
    }
    w.endArray();

    w.key("diags");
    w.beginArray();
    for (const auto& d : b->diags) {
        w.beginObject();
        w.key("severity"); w.str(severityStr(d.severity));
        w.key("name"); w.str(d.name);
        w.key("msg"); w.str(d.msg);
        w.key("span");
        if (d.hasSpan) writeSpan(w, d.span);
        else w.null();
        w.endObject();
    }
    w.endArray();

    w.key("constructs");
    w.beginArray();
    for (const auto& c : b->constructs) {
        w.beginObject();
        w.key("context"); w.str(c.ctx);
        w.key("name"); w.str(c.name);
        w.key("span"); writeSpan(w, c.span);
        w.endObject();
    }
    w.endArray();

    w.key("types");
    w.beginArray();
    for (const auto& t : b->types) {
        w.raw(t.json);
    }
    w.endArray();

    w.key("modules");
    w.beginArray();
    for (const auto& m : b->modules) {
        w.beginObject();
        w.key("def"); w.str(m.def);
        w.key("params");
        w.beginArray();
        for (const auto& [pk, pv] : m.params) {
            w.beginObject();
            w.key("name"); w.str(pk);
            w.key("value"); w.str(pv);
            w.endObject();
        }
        w.endArray();
        w.key("span"); writeSpan(w, m.span);

        w.key("ports");
        w.beginArray();
        for (const auto& p : m.ports) {
            w.beginObject();
            w.key("name"); w.str(p.name);
            w.key("dir"); w.str(dirStr(p.dir));
            w.key("var"); w.u64(p.var);
            w.endObject();
        }
        w.endArray();

        w.key("vars");
        w.beginArray();
        for (const auto& v : m.vars) {
            w.beginObject();
            w.key("name"); w.str(v.name);
            w.key("kind"); w.str(varKindStr(v.kind));
            w.key("ty"); w.u64(v.ty);
            w.key("init");
            if (v.init == kNullIdx) w.null();
            else w.u64(v.init);
            if (v.keep) {
                w.key("keep"); w.boolean(true);
            }
            w.key("span"); writeSpan(w, v.span);
            w.endObject();
        }
        w.endArray();

        w.key("exprs");
        w.beginArray();
        for (const auto& e : m.exprs) w.raw(e);
        w.endArray();

        w.key("stmts");
        w.beginArray();
        for (const auto& s : m.stmts) w.raw(s);
        w.endArray();

        w.key("assigns");
        w.beginArray();
        for (const auto& a : m.assigns) {
            w.beginObject();
            w.key("lhs"); w.u64(a.lhs);
            w.key("rhs"); w.u64(a.rhs);
            w.key("span"); writeSpan(w, a.span);
            w.endObject();
        }
        w.endArray();

        w.key("procs");
        w.beginArray();
        for (const auto& p : m.procs) {
            w.beginObject();
            w.key("kind"); w.str(procKindStr(p.kind));
            w.key("timing");
            w.beginObject();
            if (p.timingKind == 0) {
                w.key("k"); w.str("none");
            } else if (p.timingKind == 1) {
                w.key("k"); w.str("implicit");
            } else {
                w.key("k"); w.str("events");
                w.key("events");
                w.beginArray();
                for (const auto& [edge, expr] : p.events) {
                    w.beginObject();
                    w.key("edge"); w.str(edgeStr(edge));
                    w.key("expr"); w.u64(expr);
                    w.endObject();
                }
                w.endArray();
            }
            w.endObject();
            w.key("body"); w.u64(p.body);
            w.key("span"); writeSpan(w, p.span);
            w.endObject();
        }
        w.endArray();

        w.key("insts");
        w.beginArray();
        for (const auto& inst : m.insts) {
            w.beginObject();
            w.key("name"); w.str(inst.name);
            w.key("module");
            if (inst.calleeMod == kNullIdx) w.null();
            else w.u64(inst.calleeMod);
            w.key("library_cell");
            if (inst.calleeMod == kNullIdx) w.str(inst.libCell);
            else w.null();
            w.key("conn_names");
            w.beginArray();
            for (const auto& cn : inst.connNames) w.str(cn);
            w.endArray();
            w.key("conns");
            w.beginArray();
            for (uint32_t c : inst.conns) {
                if (c == kNullIdx) w.null();
                else w.u64(c);
            }
            w.endArray();
            w.key("span"); writeSpan(w, inst.span);
            w.endObject();
        }
        w.endArray();

        w.key("subs");
        w.beginArray();
        for (const auto& sub : m.subs) {
            w.beginObject();
            w.key("name"); w.str(sub.name);
            w.key("ret");
            if (sub.ret == kNullIdx) w.null();
            else w.u64(sub.ret);
            w.key("args");
            w.beginArray();
            for (const auto& [d, v] : sub.args) {
                w.beginObject();
                w.key("dir"); w.str(dirStr(d));
                w.key("var"); w.u64(v);
                w.endObject();
            }
            w.endArray();
            w.key("body"); w.u64(sub.body);
            w.key("statics");
            w.beginArray();
            w.endArray();
            w.key("span"); writeSpan(w, sub.span);
            w.endObject();
        }
        w.endArray();

        w.endObject();
    }
    w.endArray();

    w.key("top");
    w.beginArray();
    for (uint32_t t : b->tops) w.u64(t);
    w.endArray();

    w.endObject();
    return w.take();
}

} // namespace sc

using sc::ExchangeBuilder;
using sc::JsonWriter;
using sc::kNullIdx;

extern "C" {

uint32_t sc_b_add_file(void* bp, const char* path, uint32_t len) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    uint32_t idx = static_cast<uint32_t>(b->files.size());
    b->files.emplace_back(path, len);
    return idx;
}

void sc_b_add_diag(void* bp, int severity, const char* name, uint32_t name_len,
                   const char* msg, uint32_t msg_len, int has_span, ScSpan span) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    b->diags.push_back(sc::DiagRec{
        severity,
        std::string(name, name_len),
        std::string(msg, msg_len),
        has_span != 0,
        span,
    });
}

uint32_t sc_b_add_construct(void* bp, const char* ctx, uint32_t ctx_len,
                            const char* name, uint32_t name_len, ScSpan span) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    uint32_t idx = static_cast<uint32_t>(b->constructs.size());
    b->constructs.push_back(sc::ConstructRec{
        std::string(ctx, ctx_len),
        std::string(name, name_len),
        span,
    });
    return idx;
}

uint32_t sc_b_type_bits(void* bp, uint32_t width, int is_signed, int four_state,
                        const int32_t* packed_pairs, uint32_t num_packed) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    if (width == 0) width = 1;
    sc::TypeRec rec;
    rec.kind = 0;
    rec.width = width;
    rec.isSigned = is_signed != 0;
    rec.fourState = four_state != 0;
    for (uint32_t i = 0; i < num_packed; i++) {
        rec.packed.push_back({packed_pairs[2 * i], packed_pairs[2 * i + 1]});
    }
    JsonWriter w;
    w.beginObject();
    w.key("k"); w.str("bits");
    w.key("width"); w.u64(rec.width);
    w.key("signed"); w.boolean(rec.isSigned);
    w.key("four_state"); w.boolean(rec.fourState);
    w.key("packed");
    w.beginArray();
    for (const auto& d : rec.packed) {
        w.beginArray();
        w.i64(d[0]);
        w.i64(d[1]);
        w.endArray();
    }
    w.endArray();
    w.endObject();
    rec.json = w.take();
    return b->internType(std::move(rec));
}

uint32_t sc_b_type_array(void* bp, uint32_t elem_ty, int32_t left, int32_t right) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    sc::TypeRec rec;
    rec.kind = 1;
    rec.elem = elem_ty;
    rec.left = left;
    rec.right = right;
    uint32_t len = static_cast<uint32_t>(std::abs(static_cast<int64_t>(left) - right) + 1);
    rec.width = b->types[elem_ty].width * len;
    JsonWriter w;
    w.beginObject();
    w.key("k"); w.str("array");
    w.key("elem"); w.u64(elem_ty);
    w.key("left"); w.i64(left);
    w.key("right"); w.i64(right);
    w.endObject();
    rec.json = w.take();
    return b->internType(std::move(rec));
}

uint32_t sc_b_type_struct_begin(void* bp) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    uint32_t h = static_cast<uint32_t>(b->pendingStructs.size());
    b->pendingStructs.emplace_back();
    return h;
}

void sc_b_type_struct_field(void* bp, uint32_t handle, const char* name, uint32_t name_len,
                            uint32_t field_ty) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    b->pendingStructs[handle].emplace_back(std::string(name, name_len), field_ty);
}

uint32_t sc_b_type_struct_end(void* bp, uint32_t handle) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    sc::TypeRec rec;
    rec.kind = 2;
    rec.fields = std::move(b->pendingStructs[handle]);
    rec.width = 0;
    JsonWriter w;
    w.beginObject();
    w.key("k"); w.str("struct");
    w.key("fields");
    w.beginArray();
    for (const auto& [fn, fty] : rec.fields) {
        rec.width += b->types[fty].width;
        w.beginObject();
        w.key("name"); w.str(fn);
        w.key("ty"); w.u64(fty);
        w.key("init"); w.null();
        w.endObject();
    }
    w.endArray();
    w.endObject();
    rec.json = w.take();
    return b->internType(std::move(rec));
}

void sc_b_module_begin(void* bp, const char* def_name, uint32_t def_len, ScSpan span) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    sc::ModuleRec m;
    m.def.assign(def_name, def_len);
    m.span = span;
    b->cur = std::move(m);
}

void sc_b_module_param(void* bp, const char* name, uint32_t name_len,
                       const char* val, uint32_t val_len) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    b->cur->params.emplace_back(std::string(name, name_len), std::string(val, val_len));
}

void sc_b_module_port(void* bp, const char* name, uint32_t name_len, int dir, uint32_t var_idx) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    b->cur->ports.push_back(sc::PortRec{std::string(name, name_len), dir, var_idx});
}

uint32_t sc_b_module_var(void* bp, const char* name, uint32_t name_len, int kind,
                         uint32_t ty, uint32_t init_expr, int keep, ScSpan span) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    uint32_t idx = static_cast<uint32_t>(b->cur->vars.size());
    b->cur->vars.push_back(sc::VarRec{
        std::string(name, name_len), kind, ty, init_expr, keep != 0, span,
    });
    return idx;
}

void sc_b_module_var_set_init(void* bp, uint32_t var_idx, uint32_t init_expr) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    b->cur->vars[var_idx].init = init_expr;
}

void sc_b_module_var_set_keep(void* bp, uint32_t var_idx, int keep) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    b->cur->vars[var_idx].keep = keep != 0;
}

void sc_b_module_var_set_kind(void* bp, uint32_t var_idx, int kind) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    b->cur->vars[var_idx].kind = kind;
}

void sc_b_module_assign(void* bp, uint32_t lhs, uint32_t rhs, ScSpan span) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    b->cur->assigns.push_back(sc::AssignRec{lhs, rhs, span});
}

void sc_b_module_proc(void* bp, int proc_kind, int timing_kind,
                      const int* edges, const uint32_t* event_exprs, uint32_t num_events,
                      uint32_t body_stmt, ScSpan span) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    sc::ProcRec p;
    p.kind = proc_kind;
    p.timingKind = timing_kind;
    for (uint32_t i = 0; i < num_events; i++) {
        p.events.emplace_back(edges[i], event_exprs[i]);
    }
    p.body = body_stmt;
    p.span = span;
    b->cur->procs.push_back(std::move(p));
}

void sc_b_module_inst(void* bp, const char* name, uint32_t name_len,
                      uint32_t callee_mod, const char* lib_cell, uint32_t lib_cell_len,
                      const char* const* conn_names, const uint32_t* conn_name_lens,
                      const uint32_t* conns, uint32_t num_conns, ScSpan span) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    sc::InstRec inst;
    inst.name.assign(name, name_len);
    inst.calleeMod = callee_mod;
    if (callee_mod == kNullIdx && lib_cell) {
        inst.libCell.assign(lib_cell, lib_cell_len);
        for (uint32_t i = 0; i < num_conns; i++) {
            inst.connNames.emplace_back(conn_names[i], conn_name_lens[i]);
        }
    }
    for (uint32_t i = 0; i < num_conns; i++) {
        inst.conns.push_back(conns[i]);
    }
    inst.span = span;
    b->cur->insts.push_back(std::move(inst));
}

uint32_t sc_b_module_sub(void* bp, const char* name, uint32_t name_len,
                         uint32_t ret_var, const int* arg_dirs, const uint32_t* arg_vars,
                         uint32_t num_args, uint32_t body_stmt, ScSpan span) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    uint32_t idx = static_cast<uint32_t>(b->cur->subs.size());
    sc::SubRec s;
    s.name.assign(name, name_len);
    s.ret = ret_var;
    for (uint32_t i = 0; i < num_args; i++) {
        s.args.emplace_back(arg_dirs[i], arg_vars[i]);
    }
    s.body = body_stmt;
    s.span = span;
    b->cur->subs.push_back(std::move(s));
    return idx;
}

uint32_t sc_b_module_end(void* bp) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    uint32_t idx = static_cast<uint32_t>(b->modules.size());
    b->modules.push_back(std::move(*b->cur));
    b->cur.reset();
    return idx;
}

void sc_b_add_top(void* bp, uint32_t mod_idx) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    b->tops.push_back(mod_idx);
}

uint32_t sc_b_expr_const(void* bp, const char* val_hex, uint32_t val_len,
                         const char* x_hex, uint32_t x_len,
                         const char* z_hex, uint32_t z_len,
                         uint32_t ty, ScSpan span) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    JsonWriter w;
    w.beginObject();
    w.key("k"); w.str("const");
    w.key("value"); w.str(sc::normHex(std::string_view(val_hex, val_len)));
    w.key("x"); w.str(sc::normHex(std::string_view(x_hex, x_len)));
    w.key("z"); w.str(sc::normHex(std::string_view(z_hex, z_len)));
    w.key("ty"); w.u64(ty);
    w.key("span"); sc::writeSpan(w, span);
    w.endObject();
    return b->pushExpr(w.take(), ty);
}

uint32_t sc_b_expr_const_u64(void* bp, uint64_t val, uint32_t ty, ScSpan span) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    uint32_t width = b->types[ty].width;
    if (width < 64) val &= (uint64_t(1) << width) - 1;
    std::string h = sc::u64ToHex(val);
    return sc_b_expr_const(bp, h.data(), static_cast<uint32_t>(h.size()),
                           "0", 1, "0", 1, ty, span);
}

uint32_t sc_b_expr_ref(void* bp, uint32_t var_idx, uint32_t ty, ScSpan span) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    JsonWriter w;
    w.beginObject();
    w.key("k"); w.str("ref");
    w.key("var"); w.u64(var_idx);
    w.key("ty"); w.u64(ty);
    w.key("span"); sc::writeSpan(w, span);
    w.endObject();
    return b->pushExpr(w.take(), ty);
}

uint32_t sc_b_expr_unary(void* bp, int op, uint32_t a, uint32_t ty, ScSpan span) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    JsonWriter w;
    w.beginObject();
    w.key("k"); w.str("unary");
    w.key("op"); w.str(sc::unaryStr(op));
    w.key("a"); w.u64(a);
    w.key("ty"); w.u64(ty);
    w.key("span"); sc::writeSpan(w, span);
    w.endObject();
    return b->pushExpr(w.take(), ty);
}

uint32_t sc_b_expr_binary(void* bp, int op, uint32_t a, uint32_t b_expr, uint32_t ty, ScSpan span) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    JsonWriter w;
    w.beginObject();
    w.key("k"); w.str("binary");
    w.key("op"); w.str(sc::binStr(op));
    w.key("a"); w.u64(a);
    w.key("b"); w.u64(b_expr);
    w.key("ty"); w.u64(ty);
    w.key("span"); sc::writeSpan(w, span);
    w.endObject();
    return b->pushExpr(w.take(), ty);
}

uint32_t sc_b_expr_cond(void* bp, uint32_t c, uint32_t a, uint32_t b_expr, uint32_t ty, ScSpan span) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    JsonWriter w;
    w.beginObject();
    w.key("k"); w.str("cond");
    w.key("c"); w.u64(c);
    w.key("a"); w.u64(a);
    w.key("b"); w.u64(b_expr);
    w.key("ty"); w.u64(ty);
    w.key("span"); sc::writeSpan(w, span);
    w.endObject();
    return b->pushExpr(w.take(), ty);
}

uint32_t sc_b_expr_concat(void* bp, const uint32_t* items, uint32_t count, uint32_t ty, ScSpan span) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    JsonWriter w;
    w.beginObject();
    w.key("k"); w.str("concat");
    w.key("items");
    w.beginArray();
    for (uint32_t i = 0; i < count; i++) w.u64(items[i]);
    w.endArray();
    w.key("ty"); w.u64(ty);
    w.key("span"); sc::writeSpan(w, span);
    w.endObject();
    return b->pushExpr(w.take(), ty);
}

uint32_t sc_b_expr_repl(void* bp, uint32_t count, uint32_t a, uint32_t ty, ScSpan span) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    JsonWriter w;
    w.beginObject();
    w.key("k"); w.str("repl");
    w.key("count"); w.u64(count);
    w.key("a"); w.u64(a);
    w.key("ty"); w.u64(ty);
    w.key("span"); sc::writeSpan(w, span);
    w.endObject();
    return b->pushExpr(w.take(), ty);
}

uint32_t sc_b_expr_conv(void* bp, int conv_kind, uint32_t a, uint32_t ty, ScSpan span) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    uint32_t srcW = b->types[b->cur->exprTys[a]].width;
    uint32_t dstW = b->types[ty].width;
    // Enforce format rule RTL0106: `resize` iff width differs, `keep` iff width equals.
    const char* kind = (srcW == dstW) ? "keep" : "resize";
    (void)conv_kind;
    JsonWriter w;
    w.beginObject();
    w.key("k"); w.str("conv");
    w.key("kind"); w.str(kind);
    w.key("a"); w.u64(a);
    w.key("ty"); w.u64(ty);
    w.key("span"); sc::writeSpan(w, span);
    w.endObject();
    return b->pushExpr(w.take(), ty);
}

uint32_t sc_b_expr_index(void* bp, uint32_t base, uint32_t index,
                         int32_t left, int32_t right, uint32_t elem, uint32_t ty, ScSpan span) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    JsonWriter w;
    w.beginObject();
    w.key("k"); w.str("index");
    w.key("base"); w.u64(base);
    w.key("index"); w.u64(index);
    w.key("left"); w.i64(left);
    w.key("right"); w.i64(right);
    w.key("elem"); w.u64(elem);
    w.key("ty"); w.u64(ty);
    w.key("span"); sc::writeSpan(w, span);
    w.endObject();
    return b->pushExpr(w.take(), ty);
}

uint32_t sc_b_expr_range(void* bp, uint32_t base, int64_t msb, int64_t lsb,
                         int32_t left, int32_t right, uint32_t elem, uint32_t ty, ScSpan span) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    JsonWriter w;
    w.beginObject();
    w.key("k"); w.str("range");
    w.key("base"); w.u64(base);
    w.key("msb"); w.i64(msb);
    w.key("lsb"); w.i64(lsb);
    w.key("left"); w.i64(left);
    w.key("right"); w.i64(right);
    w.key("elem"); w.u64(elem);
    w.key("ty"); w.u64(ty);
    w.key("span"); sc::writeSpan(w, span);
    w.endObject();
    return b->pushExpr(w.take(), ty);
}

uint32_t sc_b_expr_part(void* bp, uint32_t base, uint32_t start, uint32_t width, int part_dir,
                        int32_t left, int32_t right, uint32_t elem, uint32_t ty, ScSpan span) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    JsonWriter w;
    w.beginObject();
    w.key("k"); w.str("part");
    w.key("base"); w.u64(base);
    w.key("start"); w.u64(start);
    w.key("width"); w.u64(width);
    w.key("dir"); w.str(part_dir == 0 ? "up" : "down");
    w.key("left"); w.i64(left);
    w.key("right"); w.i64(right);
    w.key("elem"); w.u64(elem);
    w.key("ty"); w.u64(ty);
    w.key("span"); sc::writeSpan(w, span);
    w.endObject();
    return b->pushExpr(w.take(), ty);
}

uint32_t sc_b_expr_field(void* bp, uint32_t base, uint32_t field_idx, uint32_t ty, ScSpan span) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    JsonWriter w;
    w.beginObject();
    w.key("k"); w.str("field");
    w.key("base"); w.u64(base);
    w.key("index"); w.u64(field_idx);
    w.key("ty"); w.u64(ty);
    w.key("span"); sc::writeSpan(w, span);
    w.endObject();
    return b->pushExpr(w.take(), ty);
}

uint32_t sc_b_expr_call(void* bp, uint32_t sub_idx, const uint32_t* args, uint32_t num_args,
                        uint32_t ty, ScSpan span) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    JsonWriter w;
    w.beginObject();
    w.key("k"); w.str("call");
    w.key("sub"); w.u64(sub_idx);
    w.key("args");
    w.beginArray();
    for (uint32_t i = 0; i < num_args; i++) w.u64(args[i]);
    w.endArray();
    w.key("ty"); w.u64(ty);
    w.key("span"); sc::writeSpan(w, span);
    w.endObject();
    return b->pushExpr(w.take(), ty);
}

uint32_t sc_b_expr_pattern(void* bp, const uint32_t* items, uint32_t count, uint32_t ty, ScSpan span) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    JsonWriter w;
    w.beginObject();
    w.key("k"); w.str("pattern");
    w.key("items");
    w.beginArray();
    for (uint32_t i = 0; i < count; i++) w.u64(items[i]);
    w.endArray();
    w.key("ty"); w.u64(ty);
    w.key("span"); sc::writeSpan(w, span);
    w.endObject();
    return b->pushExpr(w.take(), ty);
}

uint32_t sc_b_expr_assign(void* bp, uint32_t lhs, uint32_t rhs, int nonblocking, int op,
                          uint32_t ty, ScSpan span) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    JsonWriter w;
    w.beginObject();
    w.key("k"); w.str("assign");
    w.key("lhs"); w.u64(lhs);
    w.key("rhs"); w.u64(rhs);
    w.key("nonblocking"); w.boolean(nonblocking != 0);
    w.key("op");
    if (op < 0) w.null();
    else w.str(sc::binStr(op));
    w.key("ty"); w.u64(ty);
    w.key("span"); sc::writeSpan(w, span);
    w.endObject();
    return b->pushExpr(w.take(), ty);
}

uint32_t sc_b_expr_unsupported(void* bp, uint32_t use_idx, uint32_t ty, ScSpan span) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    JsonWriter w;
    w.beginObject();
    w.key("k"); w.str("unsupported");
    w.key("use_"); w.u64(use_idx);
    w.key("ty"); w.u64(ty);
    w.key("span"); sc::writeSpan(w, span);
    w.endObject();
    return b->pushExpr(w.take(), ty);
}

uint32_t sc_b_stmt_empty(void* bp, ScSpan span) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    JsonWriter w;
    w.beginObject();
    w.key("k"); w.str("empty");
    w.key("span"); sc::writeSpan(w, span);
    w.endObject();
    return b->pushStmt(w.take());
}

uint32_t sc_b_stmt_block(void* bp, const uint32_t* items, uint32_t count, ScSpan span) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    JsonWriter w;
    w.beginObject();
    w.key("k"); w.str("block");
    w.key("items");
    w.beginArray();
    for (uint32_t i = 0; i < count; i++) w.u64(items[i]);
    w.endArray();
    w.key("span"); sc::writeSpan(w, span);
    w.endObject();
    return b->pushStmt(w.take());
}

uint32_t sc_b_stmt_expr(void* bp, uint32_t expr_idx, ScSpan span) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    JsonWriter w;
    w.beginObject();
    w.key("k"); w.str("expr");
    w.key("e"); w.u64(expr_idx);
    w.key("span"); sc::writeSpan(w, span);
    w.endObject();
    return b->pushStmt(w.take());
}

uint32_t sc_b_stmt_local(void* bp, uint32_t var_idx, uint32_t init_expr, ScSpan span) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    JsonWriter w;
    w.beginObject();
    w.key("k"); w.str("local");
    w.key("var"); w.u64(var_idx);
    w.key("init");
    if (init_expr == kNullIdx) w.null();
    else w.u64(init_expr);
    w.key("span"); sc::writeSpan(w, span);
    w.endObject();
    return b->pushStmt(w.take());
}

uint32_t sc_b_stmt_if(void* bp, uint32_t cond, uint32_t then_stmt, uint32_t else_stmt,
                      int check, ScSpan span) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    JsonWriter w;
    w.beginObject();
    w.key("k"); w.str("if");
    w.key("cond"); w.u64(cond);
    w.key("then_"); w.u64(then_stmt);
    w.key("else_");
    if (else_stmt == kNullIdx) w.null();
    else w.u64(else_stmt);
    w.key("check"); w.str(sc::checkStr(check));
    w.key("span"); sc::writeSpan(w, span);
    w.endObject();
    return b->pushStmt(w.take());
}

uint32_t sc_b_case_begin(void* bp, int case_kind, int check, uint32_t sel, ScSpan span) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    uint32_t h = static_cast<uint32_t>(b->pendingCases.size());
    b->pendingCases.push_back(sc::PendingCase{case_kind, check, sel, span, {}, kNullIdx});
    return h;
}

void sc_b_case_item(void* bp, uint32_t case_handle, const uint32_t* matches, uint32_t num_matches,
                    const uint32_t* range_lo, const uint32_t* range_hi, uint32_t num_ranges,
                    uint32_t body_stmt) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    sc::CaseItemRec item;
    for (uint32_t i = 0; i < num_matches; i++) item.matches.push_back(matches[i]);
    for (uint32_t i = 0; i < num_ranges; i++) item.ranges.emplace_back(range_lo[i], range_hi[i]);
    item.body = body_stmt;
    b->pendingCases[case_handle].items.push_back(std::move(item));
}

void sc_b_case_default(void* bp, uint32_t case_handle, uint32_t default_stmt) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    b->pendingCases[case_handle].defaultStmt = default_stmt;
}

uint32_t sc_b_case_end(void* bp, uint32_t case_handle) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    auto& pc = b->pendingCases[case_handle];
    JsonWriter w;
    w.beginObject();
    w.key("k"); w.str("case");
    w.key("kind"); w.str(sc::caseKindStr(pc.kind));
    w.key("check"); w.str(sc::checkStr(pc.check));
    w.key("sel"); w.u64(pc.sel);
    w.key("items");
    w.beginArray();
    for (const auto& it : pc.items) {
        w.beginObject();
        w.key("matches");
        w.beginArray();
        for (uint32_t m : it.matches) w.u64(m);
        w.endArray();
        w.key("ranges");
        w.beginArray();
        for (const auto& [lo, hi] : it.ranges) {
            w.beginObject();
            w.key("lo");
            if (lo == kNullIdx) w.null(); else w.u64(lo);
            w.key("hi");
            if (hi == kNullIdx) w.null(); else w.u64(hi);
            w.endObject();
        }
        w.endArray();
        w.key("body"); w.u64(it.body);
        w.endObject();
    }
    w.endArray();
    w.key("default");
    if (pc.defaultStmt == kNullIdx) w.null();
    else w.u64(pc.defaultStmt);
    w.key("span"); sc::writeSpan(w, pc.span);
    w.endObject();
    return b->pushStmt(w.take());
}

uint32_t sc_b_stmt_for(void* bp, const uint32_t* init_stmts, uint32_t num_init,
                       uint32_t cond_expr, const uint32_t* step_exprs, uint32_t num_step,
                       uint32_t body_stmt, ScSpan span) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    JsonWriter w;
    w.beginObject();
    w.key("k"); w.str("for");
    w.key("init");
    w.beginArray();
    for (uint32_t i = 0; i < num_init; i++) w.u64(init_stmts[i]);
    w.endArray();
    w.key("cond");
    if (cond_expr == kNullIdx) w.null();
    else w.u64(cond_expr);
    w.key("step");
    w.beginArray();
    for (uint32_t i = 0; i < num_step; i++) w.u64(step_exprs[i]);
    w.endArray();
    w.key("body"); w.u64(body_stmt);
    w.key("span"); sc::writeSpan(w, span);
    w.endObject();
    return b->pushStmt(w.take());
}

uint32_t sc_b_stmt_while(void* bp, uint32_t cond_expr, uint32_t body_stmt, ScSpan span) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    JsonWriter w;
    w.beginObject();
    w.key("k"); w.str("while");
    w.key("cond"); w.u64(cond_expr);
    w.key("body"); w.u64(body_stmt);
    w.key("span"); sc::writeSpan(w, span);
    w.endObject();
    return b->pushStmt(w.take());
}

uint32_t sc_b_stmt_break(void* bp, ScSpan span) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    JsonWriter w;
    w.beginObject();
    w.key("k"); w.str("break");
    w.key("span"); sc::writeSpan(w, span);
    w.endObject();
    return b->pushStmt(w.take());
}

uint32_t sc_b_stmt_continue(void* bp, ScSpan span) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    JsonWriter w;
    w.beginObject();
    w.key("k"); w.str("continue");
    w.key("span"); sc::writeSpan(w, span);
    w.endObject();
    return b->pushStmt(w.take());
}

uint32_t sc_b_stmt_return(void* bp, uint32_t expr_idx, ScSpan span) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    JsonWriter w;
    w.beginObject();
    w.key("k"); w.str("return");
    w.key("e");
    if (expr_idx == kNullIdx) w.null();
    else w.u64(expr_idx);
    w.key("span"); sc::writeSpan(w, span);
    w.endObject();
    return b->pushStmt(w.take());
}

uint32_t sc_b_stmt_unsupported(void* bp, uint32_t use_idx, ScSpan span) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    JsonWriter w;
    w.beginObject();
    w.key("k"); w.str("unsupported");
    w.key("use_"); w.u64(use_idx);
    w.key("span"); sc::writeSpan(w, span);
    w.endObject();
    return b->pushStmt(w.take());
}

uint32_t sc_b_type_width(void* bp, uint32_t ty) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    return b->types[ty].width;
}

int sc_b_type_is_signed(void* bp, uint32_t ty) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    return b->types[ty].isSigned ? 1 : 0;
}

int sc_b_type_is_four_state(void* bp, uint32_t ty) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    return b->types[ty].fourState ? 1 : 0;
}

uint32_t sc_b_expr_type(void* bp, uint32_t expr_idx) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    return b->cur->exprTys[expr_idx];
}

uint32_t sc_b_var_type(void* bp, uint32_t var_idx) {
    auto* b = static_cast<ExchangeBuilder*>(bp);
    return b->cur->vars[var_idx].ty;
}

} // extern "C"
