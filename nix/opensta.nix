# OpenSTA, the external timing reference of the correlation gate (issue #15).
# Commit bc7af6f02679074eaf43657488ca117c05f98eed of The-OpenROAD-Project/OpenSTA (version 3.1.0
# in its CMakeLists), the OpenSTA of the pinned OpenROAD 6556255: the activity propagation of
# `power/Power.cc` is the change density that `sc-power` follows. nixpkgs does not package it. GPL-3.0: it is built as a separate binary
# and only ever run as a process by `cargo xtask bench`, never linked into the tool.
{
  lib,
  stdenv,
  fetchFromGitHub,
  cmake,
  bison,
  flex,
  swig,
  tcl,
  eigen,
  zlib,
  readline,
  cudd,
}:
stdenv.mkDerivation {
  pname = "opensta";
  version = "3.1.0-bc7af6f";
  src = fetchFromGitHub {
    owner = "The-OpenROAD-Project";
    repo = "OpenSTA";
    rev = "bc7af6f02679074eaf43657488ca117c05f98eed";
    hash = "sha256-Tg1B2Ymt4RWMcadnF+zUGsTeTT/CbYdXtBFUj8gZVRI=";
    fetchSubmodules = true;
  };
  nativeBuildInputs = [
    cmake
    bison
    flex
    swig
  ];
  buildInputs = [
    tcl
    eigen
    zlib
    readline
    cudd
  ];
  cmakeFlags = [
    "-DCUDD_DIR=${cudd}"
    "-DBUILD_TESTS=OFF"
  ];
  meta = {
    description = "OpenSTA static timing analyser (external reference, never linked)";
    homepage = "https://github.com/The-OpenROAD-Project/OpenSTA";
    license = lib.licenses.gpl3Only;
    mainProgram = "sta";
    platforms = lib.platforms.linux;
  };
}
