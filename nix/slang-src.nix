# The slang source of the pin in `slang.json`, with our patch applied. The package `slang` and the
# worker build (`workers/slang/default.nix`, which hands it to CMake as `SC_SLANG_SOURCE_DIR`)
# use it; a release build without Nix fetches the same commit and applies the same patch
# (`workers/slang/CMakeLists.txt`).
{ fetchFromGitHub, applyPatches }:
let
  pin = (builtins.fromJSON (builtins.readFile ./slang.json)).slang;
in
applyPatches {
  name = "slang-${pin.version}-src";
  src = fetchFromGitHub {
    inherit (pin) owner rev hash;
    repo = pin.name;
  };
  patches = [ (./. + "/${pin.patch}") ];
}
