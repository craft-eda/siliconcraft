#include "request.h"
#include "json.h"

#include <limits>
#include <stdexcept>

namespace sc {

namespace {

[[noreturn]] void bad(const std::string& msg) {
    throw std::runtime_error(msg);
}

const Json& reqMember(const Json& obj, std::string_view name) {
    const Json* m = obj.get(name);
    if (!m) bad("missing required member `" + std::string(name) + "`");
    return *m;
}

const std::string& asStr(const Json& v, std::string_view ctx) {
    if (v.kind != Json::Kind::String) bad(std::string(ctx) + " must be a string");
    return v.s;
}

bool asBool(const Json& v, std::string_view ctx) {
    if (v.kind != Json::Kind::Bool) bad(std::string(ctx) + " must be a boolean");
    return v.b;
}

uint32_t asU32(const Json& v, std::string_view ctx) {
    if (v.kind != Json::Kind::Number || !v.isUint || v.u > std::numeric_limits<uint32_t>::max())
        bad(std::string(ctx) + " must be an unsigned 32-bit integer");
    return static_cast<uint32_t>(v.u);
}

} // namespace

GhdlRequest parseGhdlRequest(std::string_view text) {
    Json root = parseJson(text);
    if (root.kind != Json::Kind::Object) bad("request must be a JSON object");

    if (asStr(reqMember(root, "format"), "format") != "sc-ghdl-request")
        bad("unknown request format");
    if (asU32(reqMember(root, "version"), "version") != 1)
        bad("unsupported request version");

    GhdlRequest req;

    const Json& sources = reqMember(root, "sources");
    if (sources.kind != Json::Kind::Array) bad("sources must be an array");
    for (const auto& item : sources.items) {
        if (item.kind != Json::Kind::Object) bad("source entry must be an object");
        VhdlSource s;
        s.library = asStr(reqMember(item, "library"), "source.library");
        s.path = asStr(reqMember(item, "path"), "source.path");
        s.text = asStr(reqMember(item, "text"), "source.text");
        if (s.library.empty()) bad("source.library must not be empty");
        if (s.path.empty()) bad("source.path must not be empty");
        req.sources.push_back(std::move(s));
    }

    const Json& top = reqMember(root, "top");
    if (top.kind != Json::Kind::Array) bad("top must be an array");
    for (const auto& item : top.items) {
        req.top.push_back(asStr(item, "top[]"));
    }

    const Json& generics = reqMember(root, "generics");
    if (generics.kind != Json::Kind::Array) bad("generics must be an array");
    for (const auto& item : generics.items) {
        if (item.kind != Json::Kind::Object) bad("generic entry must be an object");
        req.generics.emplace_back(
            asStr(reqMember(item, "name"), "generic.name"),
            asStr(reqMember(item, "value"), "generic.value")
        );
    }

    const Json& limits = reqMember(root, "limits");
    if (limits.kind != Json::Kind::Object) bad("limits must be an object");
    req.limits.maxHierarchyDepth = asU32(reqMember(limits, "max_hierarchy_depth"), "limits.max_hierarchy_depth");
    req.limits.maxGenerateSteps = asU32(reqMember(limits, "max_generate_steps"), "limits.max_generate_steps");
    req.limits.errorLimit = asU32(reqMember(limits, "error_limit"), "limits.error_limit");

    const Json& options = reqMember(root, "options");
    if (options.kind != Json::Kind::Object) bad("options must be an object");
    req.options.std = asStr(reqMember(options, "std"), "options.std");
    if (req.options.std != "vhdl-1993" && req.options.std != "vhdl-2008" && req.options.std != "vhdl-2019")
        bad("unknown options.std `" + req.options.std + "`");
    req.options.relaxed = asBool(reqMember(options, "relaxed"), "options.relaxed");

    return req;
}

} // namespace sc
