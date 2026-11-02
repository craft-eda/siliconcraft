# The PULP benchmark suite (pulp-platform/eda-benchmarks), release v0.1.0: the RTL-only package
# `pulp-benchmarks-v0.1.0.tar.gz` (Apache-2.0 for the suite, each design under its own licence;
# `LICENSE` lists them). The package holds 23 variants of 16 designs with their file lists,
# Slang options, ASAP7 SDC and Yosys scripts. The output is the unpacked package, whose
# `VERSION` and `SOURCE_COMMIT` name the release; `SC_PULP_BENCH` points at it. The corpus
# manifest `bench/corpus/pulp.toml` is generated from it and never repeats the version or hash.
#
# A newer release: change the version below and set `hash` to the one nix prints. To follow the
# git repository instead, its `setup.sh` must run (Bender, generators, patches), so a commit
# would be pinned by building the package in a derivation from a pinned clone.
{ fetchzip }:
let
  version = "0.1.0";
in
fetchzip {
  pname = "pulp-benchmarks";
  inherit version;
  url = "https://github.com/pulp-platform/eda-benchmarks/releases/download/v${version}/pulp-benchmarks-v${version}.tar.gz";
  hash = "sha256-kD6zdb9XFXFIMf2M8upUKQ7vNhOhIBHfqHfxJ0O6ZzM=";
}
