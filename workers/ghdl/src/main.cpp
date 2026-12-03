// sc-ghdl-worker: elaborates a VHDL request bundle with libghdl and writes a canonical exchange.
//
//   sc-ghdl-worker --request bundle.json --out exchange.json
//   sc-ghdl-worker --list-kinds
//   sc-ghdl-worker --version
//
// Exit 0 when the exchange is written (also when GHDL reports errors), 2 with a message on
// standard error when the request is not valid, 1 on an internal error, 4 when the file
// system sandbox cannot be set up.

#include <cstdint>
#include <fstream>
#include <iostream>
#include <sstream>
#include <stdexcept>
#include <string>
#include <vector>

#include "builder.h"
#include "request.h"
#include "sandbox.h"

#ifndef SC_WORKER_VERSION
#error "SC_WORKER_VERSION must be defined"
#endif

#ifndef SC_GHDL_PREFIX
#error "SC_GHDL_PREFIX must be defined"
#endif

extern "C" {
void adainit();
void adafinal();
void libghdl_init();

int sc_ghdl_init(const char* prefix, uint32_t prefix_len, const char* std_flag, uint32_t std_len,
                 int relaxed, uint32_t error_limit);
uint32_t sc_ghdl_add_source(void* builder, const char* lib, uint32_t lib_len, const char* path,
                            uint32_t path_len, const char* text, uint32_t text_len);
void sc_ghdl_add_generic(const char* name, uint32_t name_len, const char* val, uint32_t val_len);
int sc_ghdl_elaborate(void* builder, const char* const* tops, const uint32_t* top_lens,
                      uint32_t num_tops, uint32_t max_depth, uint32_t max_gen_steps);
void sc_ghdl_list_kinds();
}

namespace {

constexpr int kExitInternal = 1;
constexpr int kExitInvalid = 2;
constexpr int kExitNoSandbox = 4;

int usage() {
    std::cerr << "usage: sc-ghdl-worker --request bundle.json --out exchange.json\n"
                 "       sc-ghdl-worker --list-kinds | --version\n";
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

std::string mapStdFlag(const std::string& stdOpt) {
    if (stdOpt == "vhdl-2008" || stdOpt == "08") return "--std=08";
    if (stdOpt == "vhdl-1993" || stdOpt == "93") return "--std=93";
    if (stdOpt == "vhdl-2002" || stdOpt == "02") return "--std=02";
    if (stdOpt == "vhdl-1987" || stdOpt == "87") return "--std=87";
    if (stdOpt == "vhdl-2019" || stdOpt == "19") return "--std=19";
    return "";
}

int run(const std::string& requestPath, const std::string& outPath) {
    // Open output before enabling the sandbox: after Landlock no new file can be opened.
    std::ofstream outFile(outPath, std::ios::binary | std::ios::trunc);
    if (!outFile) {
        std::cerr << "cannot create " << outPath << "\n";
        return kExitInvalid;
    }
    std::string bytes;
    if (!readFile(requestPath, bytes)) {
        std::cerr << "cannot read " << requestPath << "\n";
        return kExitInvalid;
    }

    sc::GhdlRequest req;
    try {
        req = sc::parseGhdlRequest(bytes);
    } catch (const std::exception& e) {
        std::cerr << "invalid request: " << e.what() << "\n";
        return kExitInvalid;
    }

    std::string stdFlag = mapStdFlag(req.options.std);
    if (stdFlag.empty()) {
        std::cerr << "invalid request: unsupported VHDL standard '" << req.options.std << "'\n";
        return kExitInvalid;
    }

    // Initialize libghdl and preload std + ieee packages from SC_GHDL_PREFIX before Landlock.
    libghdl_init();
    std::string prefix = SC_GHDL_PREFIX;
    int initRc = sc_ghdl_init(prefix.data(), static_cast<uint32_t>(prefix.size()), stdFlag.data(),
                              static_cast<uint32_t>(stdFlag.size()), req.options.relaxed ? 1 : 0,
                              req.limits.errorLimit);
    if (initRc != 0) {
        std::cerr << "internal error: libghdl initialization failed (" << initRc << ")\n";
        return kExitInternal;
    }

    // From here on the worker cannot open any file. It does not run without the sandbox.
    if (std::string why = sc::denyFileAccess(); !why.empty()) {
        std::cerr << "cannot deny file access (Landlock is needed): " << why << "\n";
        return kExitNoSandbox;
    }

    sc::ExchangeBuilder* builder = sc::createBuilder(SC_WORKER_VERSION);
    try {
        for (const auto& s : req.sources) {
            std::string lib = s.library.empty() ? "work" : s.library;
            sc_ghdl_add_source(builder, lib.data(), static_cast<uint32_t>(lib.size()),
                               s.path.data(), static_cast<uint32_t>(s.path.size()), s.text.data(),
                               static_cast<uint32_t>(s.text.size()));
        }
        for (const auto& g : req.generics) {
            sc_ghdl_add_generic(g.first.data(), static_cast<uint32_t>(g.first.size()),
                                g.second.data(), static_cast<uint32_t>(g.second.size()));
        }

        std::vector<const char*> topPtrs;
        std::vector<uint32_t> topLens;
        topPtrs.reserve(req.top.size());
        topLens.reserve(req.top.size());
        for (const auto& t : req.top) {
            topPtrs.push_back(t.data());
            topLens.push_back(static_cast<uint32_t>(t.size()));
        }

        sc_ghdl_elaborate(builder, topPtrs.empty() ? nullptr : topPtrs.data(),
                          topLens.empty() ? nullptr : topLens.data(),
                          static_cast<uint32_t>(topPtrs.size()), req.limits.maxHierarchyDepth,
                          req.limits.maxGenerateSteps);

        std::string out = sc::finishBuilderJson(builder);
        sc::destroyBuilder(builder);
        builder = nullptr;

        outFile.write(out.data(), static_cast<std::streamsize>(out.size()));
        outFile.flush();
        if (!outFile) {
            std::cerr << "cannot write " << outPath << "\n";
            return kExitInternal;
        }
    } catch (...) {
        if (builder) sc::destroyBuilder(builder);
        throw;
    }
    return 0;
}

} // namespace

int main(int argc, char** argv) {
    std::string request, out;
    bool list = false, version = false;
    for (int i = 1; i < argc; i++) {
        std::string a = argv[i];
        if (a == "--request" && i + 1 < argc) request = argv[++i];
        else if (a == "--out" && i + 1 < argc) out = argv[++i];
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
            libghdl_init();
            sc_ghdl_list_kinds();
            return 0;
        }
        if (request.empty() || out.empty()) return usage();
        return run(request, out);
    } catch (const std::exception& e) {
        std::cerr << "internal error: " << e.what() << "\n";
        return kExitInternal;
    }
}
