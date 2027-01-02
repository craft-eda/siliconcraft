# Aeneas and Charon, which translate `crates/craft-lrat/src/proved.rs` to Lean, at commit
# f06cd91e15348b9f52dd41a932ba96f5c3cfbb95 of AeneasVerif/aeneas (Apache-2.0), with the Charon
# commit, the Rust nightly and the OCaml packages of its own lock file. Not in nixpkgs.
#
# The flake is read by its commit and hash here and is not an input of our `flake.nix`: its inputs
# (F*, HOL4, a second and a third nixpkgs) would all go into our lock file.
#
# `bin/aeneas` and `bin/charon`. The Lean library of the same commit is a dependency of
# `crates/craft-lrat/lean/lakefile.toml`; a new commit changes both files.
{ stdenv }:
let
  flake = builtins.getFlake "github:AeneasVerif/aeneas/f06cd91e15348b9f52dd41a932ba96f5c3cfbb95?narHash=sha256-LeEXxqA5X8Xe54t8egJA4hXFbZyAKWc4Ar1OUGBvu10%3D";
in
flake.packages.${stdenv.hostPlatform.system}.aeneas
