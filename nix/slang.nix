# slang, the SystemVerilog front end (its `slang` driver is a tool of the equivalence check).
# The release, commit, hash and patch are in `slang.json`, which the CMake recipe of the worker
# (`workers/slang/CMakeLists.txt`) reads too (MIT, `LICENSE`; bundled parts under `LICENSES/`,
# see `REUSE.toml`). nixpkgs carries an older release, so this overrides the source of its
# `sv-lang` package and reuses its dependency handling.
{ sv-lang, callPackage }:
sv-lang.overrideAttrs (_: {
  version = (builtins.fromJSON (builtins.readFile ./slang.json)).slang.version;
  src = callPackage ./slang-src.nix { };
})
