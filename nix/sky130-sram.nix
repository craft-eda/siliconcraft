# The three OpenRAM sky130 SRAM macros of efabless/sky130_sram_macros (Apache-2.0) at the
# TT 1p8V 25C corner: LEF, Liberty and the OpenRAM log of each. They are the calibration
# data of the abstract SRAM views (`design/library-and-delay/sram-abstract-views`). Only these files are
# fetched, because each macro folder also holds a GDS of 9 to 15 MB. The output holds
# `<macro>.lef`, `<macro>_TT_1p8V_25C.lib` and `<macro>.log`. `SC_SKY130_SRAM` points at it.
{ fetchFromGitHub, runCommand }:
let
  src = fetchFromGitHub {
    owner = "efabless";
    repo = "sky130_sram_macros";
    rev = "ebfbf5775c8cd433ad38a4d825e46c2275231511";
    sparseCheckout = [
      "/LICENSE"
      "/sky130_sram_1kbyte_1rw1r_32x256_8/*.lef"
      "/sky130_sram_1kbyte_1rw1r_32x256_8/*_TT_1p8V_25C.lib"
      "/sky130_sram_1kbyte_1rw1r_32x256_8/*.log"
      "/sky130_sram_1kbyte_1rw1r_8x1024_8/*.lef"
      "/sky130_sram_1kbyte_1rw1r_8x1024_8/*_TT_1p8V_25C.lib"
      "/sky130_sram_1kbyte_1rw1r_8x1024_8/*.log"
      "/sky130_sram_2kbyte_1rw1r_32x512_8/*.lef"
      "/sky130_sram_2kbyte_1rw1r_32x512_8/*_TT_1p8V_25C.lib"
      "/sky130_sram_2kbyte_1rw1r_32x512_8/*.log"
    ];
    nonConeMode = true;
    hash = "sha256-Z2cQYrxAf2QA/F7BAIRwOu9LpGx5K/L/5ap1Qs8ROPM=";
  };
in
runCommand "sky130-sram-macros" { } ''
  mkdir -p $out
  cp ${src}/LICENSE $out/
  cp ${src}/sky130_sram_*/*.lef ${src}/sky130_sram_*/*_TT_1p8V_25C.lib ${src}/sky130_sram_*/*.log $out/
  chmod 0444 $out/*
''
