#include "request.h"

#include <set>

#include "json.h"

namespace sc {

namespace {

const Json& need(const Json& obj, std::string_view name, Json::Kind kind, const char* what) {
    const Json* v = obj.get(name);
    if (!v) throw RequestError(std::string("the request has no member `") + std::string(name) + "`");
    if (v->kind != kind)
        throw RequestError(std::string("member `") + std::string(name) + "` is not " + what);
    return *v;
}

std::vector<SourceText> files(const Json& obj, std::string_view name) {
    std::vector<SourceText> out;
    for (auto& f : need(obj, name, Json::Kind::Array, "an array").items) {
        if (f.kind != Json::Kind::Object)
            throw RequestError(std::string("an entry of `") + std::string(name) + "` is not an object");
        out.push_back({need(f, "path", Json::Kind::String, "a string").s,
                       need(f, "text", Json::Kind::String, "a string").s});
    }
    return out;
}

std::vector<std::string> strings(const Json& obj, std::string_view name) {
    std::vector<std::string> out;
    for (auto& s : need(obj, name, Json::Kind::Array, "an array").items) {
        if (s.kind != Json::Kind::String)
            throw RequestError(std::string("an entry of `") + std::string(name) + "` is not a string");
        out.push_back(s.s);
    }
    return out;
}

uint64_t number(const Json& obj, std::string_view name, uint64_t max) {
    const Json& v = need(obj, name, Json::Kind::Number, "a number");
    if (!v.isUint || v.u > max)
        throw RequestError(std::string("limit `") + std::string(name) + "` is out of range");
    return v.u;
}

} // namespace

Request parseRequest(std::string_view bytes) {
    Json doc;
    try {
        doc = parseJson(bytes);
    } catch (const JsonError& e) {
        throw RequestError(std::string("the request is not valid JSON: ") + e.what());
    }
    if (doc.kind != Json::Kind::Object) throw RequestError("the request is not an object");
    if (need(doc, "format", Json::Kind::String, "a string").s != "sc-slang-request")
        throw RequestError("the request format is not sc-slang-request");
    const Json& ver = need(doc, "version", Json::Kind::Number, "a number");
    if (!ver.isUint || ver.u != 2) throw RequestError("the request version is not 2");

    Request r;
    const std::string& unit = need(doc, "unit", Json::Kind::String, "a string").s;
    if (unit == "single") r.perFile = false;
    else if (unit == "per_file") r.perFile = true;
    else throw RequestError("`unit` is neither `single` nor `per_file`");
    r.sources = files(doc, "sources");
    r.headers = files(doc, "headers");
    if (r.sources.empty()) throw RequestError("the request has no source file");
    std::set<std::string> seen;
    for (auto* v : {&r.sources, &r.headers})
        for (auto& f : *v)
            if (!seen.insert(f.path).second)
                throw RequestError("the logical path `" + f.path + "` is used twice");
    r.includeDirs = strings(doc, "include_dirs");
    for (auto& d : need(doc, "defines", Json::Kind::Array, "an array").items) {
        if (d.kind != Json::Kind::Object) throw RequestError("a define is not an object");
        Define def;
        def.name = need(d, "name", Json::Kind::String, "a string").s;
        const Json* val = d.get("value");
        if (!val) throw RequestError("a define has no `value`");
        if (val->kind == Json::Kind::String) def.value = val->s;
        else if (val->kind != Json::Kind::Null) throw RequestError("a define value is not a string or null");
        if (def.name.empty()) throw RequestError("a define has an empty name");
        r.defines.push_back(std::move(def));
    }
    r.top = strings(doc, "top");
    for (auto& p : need(doc, "params", Json::Kind::Array, "an array").items) {
        if (p.kind != Json::Kind::Object) throw RequestError("a parameter is not an object");
        r.params.push_back({need(p, "name", Json::Kind::String, "a string").s,
                            need(p, "value", Json::Kind::String, "a string").s});
    }
    const Json& lim = need(doc, "limits", Json::Kind::Object, "an object");
    constexpr uint64_t u32 = UINT32_MAX;
    r.limits.maxHierarchyDepth = static_cast<uint32_t>(number(lim, "max_hierarchy_depth", u32));
    r.limits.maxCheckerInstanceDepth = static_cast<uint32_t>(number(lim, "max_checker_instance_depth", u32));
    r.limits.maxGenerateSteps = static_cast<uint32_t>(number(lim, "max_generate_steps", u32));
    r.limits.maxConstexprDepth = static_cast<uint32_t>(number(lim, "max_constexpr_depth", u32));
    r.limits.maxConstexprSteps = static_cast<uint32_t>(number(lim, "max_constexpr_steps", u32));
    r.limits.maxConstantSize = number(lim, "max_constant_size", UINT64_MAX);
    r.limits.maxDefparamSteps = static_cast<uint32_t>(number(lim, "max_defparam_steps", u32));
    r.limits.maxDefparamBlocks = static_cast<uint32_t>(number(lim, "max_defparam_blocks", u32));
    r.limits.maxInstanceArray = static_cast<uint32_t>(number(lim, "max_instance_array", u32));
    r.limits.maxEnumValues = static_cast<uint32_t>(number(lim, "max_enum_values", u32));
    r.limits.maxRecursiveClassSpecialization =
        static_cast<uint32_t>(number(lim, "max_recursive_class_specialization", u32));
    r.limits.errorLimit = static_cast<uint32_t>(number(lim, "error_limit", u32));
    const Json& opt = need(doc, "options", Json::Kind::Object, "an object");
    const std::string& compat = need(opt, "compat", Json::Kind::String, "a string").s;
    if (compat == "default") r.options.compatVcs = false;
    else if (compat == "vcs") r.options.compatVcs = true;
    else throw RequestError("option `compat` is neither `default` nor `vcs`");
    r.options.allowUseBeforeDeclare =
        need(opt, "allow_use_before_declare", Json::Kind::Bool, "a boolean").b;
    const Json* ts = opt.get("default_timescale");
    if (!ts) throw RequestError("the request has no option `default_timescale`");
    if (ts->kind == Json::Kind::String) r.options.defaultTimescale = ts->s;
    else if (ts->kind != Json::Kind::Null)
        throw RequestError("option `default_timescale` is not a string or null");
    r.options.translateOff = need(opt, "translate_off", Json::Kind::Bool, "a boolean").b;
    r.options.synthesisDefine = need(opt, "synthesis_define", Json::Kind::Bool, "a boolean").b;
    const Json& set = need(doc, "settings", Json::Kind::Object, "an object");
    const std::string& lang = need(set, "language_version", Json::Kind::String, "a string").s;
    bool known = false;
    for (auto v : {slang::LanguageVersion::v1364_2005, slang::LanguageVersion::v1800_2017,
                   slang::LanguageVersion::v1800_2023}) {
        if (slang::toString(v) == lang) {
            r.settings.languageVersion = v;
            known = true;
        }
    }
    if (!known) throw RequestError("`language_version` is not a version of slang");
    r.settings.ignoreUnknownModules =
        need(set, "ignore_unknown_modules", Json::Kind::Bool, "a boolean").b;
    for (auto& f : need(set, "translate_off_formats", Json::Kind::Array, "an array").items) {
        if (f.kind != Json::Kind::String)
            throw RequestError("an entry of `translate_off_formats` is not a string");
        size_t a = f.s.find(',');
        size_t b = a == std::string::npos ? a : f.s.find(',', a + 1);
        if (b == std::string::npos || f.s.find(',', b + 1) != std::string::npos)
            throw RequestError("a translate-off format is not `common,start,end`");
        r.settings.translateOffFormats.push_back(
            {f.s.substr(0, a), f.s.substr(a + 1, b - a - 1), f.s.substr(b + 1)});
    }
    r.settings.synthesisMacro = need(set, "synthesis_macro", Json::Kind::String, "a string").s;
    r.settings.synthesisName =
        r.settings.synthesisMacro.substr(0, r.settings.synthesisMacro.find('='));
    if (r.settings.synthesisName.empty() || r.settings.synthesisName.size() == r.settings.synthesisMacro.size())
        throw RequestError("`synthesis_macro` is not `NAME=VALUE`");
    if (need(set, "analysis", Json::Kind::Bool, "a boolean").b)
        throw RequestError("`analysis` is true; the worker runs no analysis");
    return r;
}

} // namespace sc
