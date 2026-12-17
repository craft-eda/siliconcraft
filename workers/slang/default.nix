# The slang worker: one C++20 binary that elaborates a request bundle and writes an exchange.
# The build is `CMakeLists.txt` (the recipe of the release build too); slang is the patched source
# of `nix/slang-src.nix` built by it, with the dependencies of nixpkgs. `VERSION` is compiled in
# and is the `slang` field of every exchange.
{
  lib,
  stdenv,
  callPackage,
  cmake,
  ninja,
  python3,
  fmt,
  boost,
  mimalloc,
  tomlplusplus,
}:
let
  version = lib.trim (builtins.readFile ./VERSION);
in
stdenv.mkDerivation {
  pname = "sc-slang-worker";
  inherit version;
  # The root is `workers/`, so the build sees the sandbox it shares with the GHDL worker.
  src = lib.fileset.toSource {
    root = ./..;
    fileset = lib.fileset.unions [
      ./CMakeLists.txt
      ./check-astjson.cmake
      ./VERSION
      ./src
      ../sandbox
    ];
  };
  sourceRoot = "source/slang";
  nativeBuildInputs = [
    cmake
    ninja
    python3
  ];
  buildInputs = [
    fmt
    boost
    mimalloc
    tomlplusplus
  ];
  cmakeFlags = [
    "-DSC_SLANG_SOURCE_DIR=${callPackage ../../nix/slang-src.nix { }}"
    "-DFETCHCONTENT_FULLY_DISCONNECTED=ON"
  ];
  installPhase = ''
    runHook preInstall
    install -D sc-slang-worker $out/bin/sc-slang-worker
    runHook postInstall
  '';
  meta.mainProgram = "sc-slang-worker";
}
