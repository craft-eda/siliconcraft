# The rtl-bench suite (`zarubaf/rtl-bench` fork snapshot v0.2.0-rc1, commit ceb772f):
# Apache-2.0 for the tooling, each design under its own licence (`designs/<design>/design.toml`
# names it). The package holds 18 variants of 15 designs (SystemVerilog, Verilog-2005 and
# VHDL-2008) with their synthesis file lists, include directories, defines, memory macros and
# clocks. The output is the unpacked package, whose `VERSION`, `SOURCE_COMMIT` and `MANIFEST.toml`
# name the release; `SC_RTL_BENCH` points at it. The corpus manifest `bench/corpus/rtl-bench.toml`
# is generated from it and never repeats the version or hash.
#
# A newer release: change the version/URL below and set `hash` to the one nix prints.
{ fetchzip }:
let
  version = "0.2.0-rc1";
in
fetchzip {
  pname = "rtl-bench";
  inherit version;
  url = "https://github.com/zarubaf/rtl-bench/archive/refs/tags/v${version}.tar.gz";
  hash = "sha256-RjgY0qlFizOFQLSasF6ESgIs/aAETUsR2YLakuezhPI=";
}
