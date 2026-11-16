# The OpenROAD pad test `skywater130_coyote_tc` at the commit of `openroad-rev.nix`: its Tcl
# script, golden DEF (`defok`), netlist, the I/O cell LEF files and Liberty file of the test
# (SkyWater PDK, Apache-2.0) and the technology LEF it reads (`test/sky130hs`). OpenROAD itself
# is BSD-3-Clause. Only these files are fetched. `SC_OPENROAD_PAD_TEST` points at the output.
{ fetchFromGitHub, runCommand }:
let
  src = fetchFromGitHub {
    owner = "The-OpenROAD-Project";
    repo = "OpenROAD";
    rev = import ./openroad-rev.nix;
    sparseCheckout = [
      "/LICENSE"
      "/src/pad/test/skywater130_coyote_tc.tcl"
      "/src/pad/test/skywater130_coyote_tc.defok"
      "/src/pad/test/skywater130_coyote_tc/coyote_tc.v"
      "/src/pad/test/skywater130_io_fd/lef"
      "/src/pad/test/skywater130_io_fd/lib"
      "/test/sky130hs/sky130hs.tlef"
    ];
    nonConeMode = true;
    hash = "sha256-PsG2rs29iIGl4R8+u1OzlCOIRdRWlYfkDTD6JZvd/7I=";
  };
in
runCommand "openroad-pad-test" { } ''
  mkdir -p $out/lef $out/lib
  cp ${src}/LICENSE $out/
  cp ${src}/src/pad/test/skywater130_coyote_tc.tcl $out/coyote_tc.tcl
  cp ${src}/src/pad/test/skywater130_coyote_tc.defok $out/coyote_tc.defok
  cp ${src}/src/pad/test/skywater130_coyote_tc/coyote_tc.v $out/
  cp ${src}/src/pad/test/skywater130_io_fd/lef/*.lef $out/lef/
  cp ${src}/src/pad/test/skywater130_io_fd/lib/*.lib $out/lib/
  cp ${src}/test/sky130hs/sky130hs.tlef $out/
  chmod -R a-w $out
''
