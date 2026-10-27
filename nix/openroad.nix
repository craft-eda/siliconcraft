# OpenROAD, the second external timing reference of the correlation gate (issue #15).
# Commit 6556255d82c707820dd400e9b8cf331b378b735e of The-OpenROAD-Project/OpenROAD (master
# on 2026-10-27), built with its submodules, without the GUI and the Python interface.
# BSD-3-Clause for OpenROAD itself; the OpenSTA in `src/sta` is GPL-3.0. nixpkgs does not
# package it. It is only ever run as a process by `cargo xtask bench`, never linked.
{
  lib,
  stdenv,
  fetchFromGitHub,
  cmake,
  bison,
  flex,
  swig,
  pkg-config,
  python3,
  tcl,
  eigen,
  zlib,
  readline,
  boost,
  abseil-cpp_202508,
  spdlog,
  fmt,
  lemon-graph,
  or-tools,
  cudd,
  libdeflate,
  tomlplusplus,
  yaml-cpp,
  bzip2,
  protobuf_32,
  re2,
  clp,
  cbc,
  glpk,
  highs,
  scip,
  libGL,
  gtest,
}:
let
  # or-tools needs exactly these two (as in its nixpkgs package); everything that links
  # against it must use the same ones.
  abseil = abseil-cpp_202508;
  protobuf = protobuf_32.override { abseil-cpp = abseil; };
in
stdenv.mkDerivation {
  pname = "openroad";
  version = "0-unstable-2026-10-27-6556255";
  src = fetchFromGitHub {
    owner = "The-OpenROAD-Project";
    repo = "OpenROAD";
    rev = "6556255d82c707820dd400e9b8cf331b378b735e";
    hash = "sha256-L7BlcaFo2g/XNr821HJJSDBe88x2/H1glKSjDqdXKys=";
    fetchSubmodules = true;
  };
  nativeBuildInputs = [
    cmake
    bison
    flex
    swig
    pkg-config
    python3
  ];
  buildInputs = [
    tcl
    eigen
    zlib
    readline
    boost
    abseil
    spdlog
    fmt
    lemon-graph
    or-tools
    cudd
    libdeflate
    tomlplusplus
    yaml-cpp
    bzip2
    protobuf
    (re2.override { abseil-cpp = abseil; })
    clp
    cbc
    glpk
    highs
    scip
    libGL
    gtest
    python3
  ];
  # hashlib.h is included inside a namespace in sv-elab; with a system fmt and boost the
  # standard headers it needs are no longer pulled in earlier, so include them first.
  postPatch = ''
    patchShebangs etc src
    sed -i '0,/^namespace slang_frontend {/s//#include <array>\n#include <atomic>\n#include <stdexcept>\n#include <algorithm>\n#include <cstring>\n#include <optional>\n#include <string>\n#include <variant>\n#include <vector>\n#include <type_traits>\n#include <cstdint>\nnamespace slang_frontend {/' third-party/sv-elab/src/slang_frontend.h
  '';
  # Only the `openroad` target is built and installed.
  makeFlags = [ "openroad" ];
  installPhase = ''
    runHook preInstall
    install -Dm755 bin/openroad $out/bin/openroad
    runHook postInstall
  '';
  cmakeFlags = [
    "-DUSE_SYSTEM_BOOST=ON"
    "-DOPENROAD_VERSION=6556255d82c707820dd400e9b8cf331b378b735e"
    "-DSLANG_USE_SYSTEM_FMT=ON"
    "-DSLANG_USE_SYSTEM_BOOST=ON"
    "-DSLANG_USE_SYSTEM_TOMLPLUSPLUS=ON"
    "-DSLANG_USE_MIMALLOC=OFF"
    "-DCMAKE_FIND_PACKAGE_TARGETS_GLOBAL=ON"
    "-DFETCHCONTENT_TRY_FIND_PACKAGE_MODE=ALWAYS"
    # Several modules add their tests whatever this says, so GoogleTest must be found.
    "-DENABLE_TESTS=ON"
    "-DBUILD_PYTHON=OFF"
    "-DBUILD_GUI=OFF"
    "-DLINK_TIME_OPTIMIZATION=OFF"
    "-DCUDD_DIR=${cudd}"
  ];
  meta = {
    description = "OpenROAD flow tools (external reference, never linked)";
    homepage = "https://github.com/The-OpenROAD-Project/OpenROAD";
    license = [
      lib.licenses.bsd3
      lib.licenses.gpl3Only
    ];
    platforms = lib.platforms.linux;
    mainProgram = "openroad";
  };
}
