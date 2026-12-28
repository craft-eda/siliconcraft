# The rtl-bench suite (craft-eda/rtl-bench), release v0.2.2: Apache-2.0 for the tooling, each
# design under its own licence (`designs/<design>/design.toml` names it). The package holds 41
# variants of 31 designs (SystemVerilog, Verilog-2005 and VHDL-2008) with their synthesis file
# lists, include directories, defines, memory macros, clocks and constraints. The output is the
# unpacked package, whose `VERSION`, `SOURCE_COMMIT` and `MANIFEST.toml` name the release;
# `SC_RTL_BENCH` points at it. The corpus manifest `bench/corpus/rtl-bench.toml` is generated from
# it and never repeats the version or hash.
#
# A newer release: change the version below and set `hash` to the one nix prints.
{ fetchzip }:
let
  version = "0.2.2";
in
fetchzip {
  pname = "rtl-bench";
  inherit version;
  url = "https://github.com/craft-eda/rtl-bench/releases/download/v${version}/rtl-bench-v${version}.tar.gz";
  hash = "sha256-yUWkmTOKBszGDslH4qx2a/EtsKl3ktwbaxMwgCSwTmA=";
}
