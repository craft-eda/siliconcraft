# The PDK functional Verilog model of the sky130_fd_sc_hd__dlclkp_1 clock gate, the reference
# of `cargo xtask bench sec --model-check` for the hand-written model in
# `bench/reference/models/`. Source: fossi-foundation/skywater-pdk-libs-sky130_fd_sc_hd at the
# commit of `nix/sky130.nix` (Apache-2.0). Only the cell file and the user-defined primitive it
# includes are fetched, in the folder layout of the repository so that the relative `include`
# of the cell file resolves: `cells/dlclkp/` and `models/udp_dlatch_p/`.
{ fetchFromGitHub, runCommand }:
let
  src = fetchFromGitHub {
    owner = "fossi-foundation";
    repo = "skywater-pdk-libs-sky130_fd_sc_hd";
    rev = "9cb2d7cb8ed4619094263614039a61b6b2d22a88";
    sparseCheckout = [
      "/cells/dlclkp/sky130_fd_sc_hd__dlclkp_1.functional.v"
      "/models/udp_dlatch_p/sky130_fd_sc_hd__udp_dlatch_p.v"
    ];
    nonConeMode = true;
    hash = "sha256-Mc1U7ZWKRfAeIBW+FYk708aadG/Ut1XMaLVCrA+q5lg=";
  };
in
runCommand "sky130-fd-sc-hd-models" { } ''
  mkdir -p $out/cells/dlclkp $out/models/udp_dlatch_p
  cp ${src}/cells/dlclkp/sky130_fd_sc_hd__dlclkp_1.functional.v $out/cells/dlclkp/
  cp ${src}/models/udp_dlatch_p/sky130_fd_sc_hd__udp_dlatch_p.v $out/models/udp_dlatch_p/
  chmod 0444 $out/cells/dlclkp/*.v $out/models/udp_dlatch_p/*.v
''
