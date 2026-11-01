# rIC3, the model checker that decides the sign-off equivalence of the pinned designs and an
# untrusted proof engine of the equivalence check (`equiv.engine`, tool `ric3` of the manifest
# `equiv-tools.json`). Version 1.5.2, commit 4d638992d8b58f5ac0295e41c690878bd9326571 of
# gipsyh/rIC3. The source comes with its dependency crates as git submodules (`deps/`). It is
# run as a separate process, never linked into the tool, so it does not enter the dependency
# graph of our crates; its licence is taken as BSD-3-Clause, the LICENSE file of the
# repository (its Cargo.toml says GPL-3.0). It builds with the stable compiler of nixpkgs.
{
  lib,
  rustPlatform,
  fetchFromGitHub,
  cmake,
  meson,
  ninja,
  pkg-config,
  python3,
  clang,
  gmp,
  m4,
}:

rustPlatform.buildRustPackage {
  pname = "ric3";
  version = "1.5.2";

  src = fetchFromGitHub {
    owner = "gipsyh";
    repo = "rIC3";
    rev = "4d638992d8b58f5ac0295e41c690878bd9326571";
    fetchSubmodules = true;
    hash = "sha256-tNp7v91L6Kv0GeidI+bZoq7sTg6dMWq1kRmEIY22CuU=";
  };

  cargoHash = "sha256-J7ooScg3ivd/H7IDRq7Cn0ugf7y0vY3Pmo6YEqcNDiU=";

  nativeBuildInputs = [
    cmake
    meson
    ninja
    pkg-config
    python3
    clang
    m4
  ];
  buildInputs = [ gmp ];
  # The Meson and CMake builds of the vendored solvers are driven by their build scripts.
  dontUseCmakeConfigure = true;
  dontUseMesonConfigure = true;
  dontUseNinjaBuild = true;
  dontUseNinjaInstall = true;
  dontUseNinjaCheck = true;

  # The test suite needs benchmark files that are not part of the source.
  doCheck = false;

  meta = {
    description = "Hardware model checker (IC3, k-induction, bounded model checking)";
    homepage = "https://github.com/gipsyh/rIC3";
    mainProgram = "ric3";
    platforms = [ "x86_64-linux" ];
  };
}
