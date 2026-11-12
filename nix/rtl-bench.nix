# The rtl-bench suite (silicon-org/rtl-bench), release v0.1.0: the package
# `rtl-bench-v0.1.0.tar.gz` (Apache-2.0 for the tooling, each design under its own licence;
# `designs/<design>/design.toml` names it). The package holds 5 variants of 5 designs with their
# synthesis file lists, include directories, defines, memory macros and clocks. The output is the
# unpacked package, whose `VERSION` and `SOURCE_COMMIT` name the release; `SC_RTL_BENCH` points at
# it. The corpus manifest `bench/corpus/rtl-bench.toml` is generated from it and never repeats the
# version or hash.
#
# A newer release: change the version below and set `hash` to the one nix prints.
{ fetchzip }:
let
  version = "0.1.0";
in
fetchzip {
  pname = "rtl-bench";
  inherit version;
  url = "https://github.com/silicon-org/rtl-bench/releases/download/v${version}/rtl-bench-v${version}.tar.gz";
  hash = "sha256-OVc7dP/ucqXSE6nE2kNtP1l8yuYHFQfSzGDIsoGn3V4=";
}
