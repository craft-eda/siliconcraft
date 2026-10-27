# OpenSTA, the external timing reference of the correlation gate (issue #15).
# Commit b3e1b3989809e1c70f265a9e7be33438c3ebf8bf of parallaxsw/OpenSTA (version 3.1.0 in
# its CMakeLists). nixpkgs does not package it. GPL-3.0: it is built as a separate binary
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
  version = "3.1.0-b3e1b39";
  src = fetchFromGitHub {
    owner = "parallaxsw";
    repo = "OpenSTA";
    rev = "b3e1b3989809e1c70f265a9e7be33438c3ebf8bf";
    hash = "sha256-iiLlzqj2WcFfdAMIynlLFudvK3y2l1eG8MV7SoOh7Lk=";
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
  cmakeFlags = [ "-DCUDD_DIR=${cudd}" ];
  meta = {
    description = "OpenSTA static timing analyser (external reference, never linked)";
    homepage = "https://github.com/parallaxsw/OpenSTA";
    license = lib.licenses.gpl3Only;
    mainProgram = "sta";
    platforms = lib.platforms.linux;
  };
}
