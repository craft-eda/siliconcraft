# OpenROAD-flow-scripts (ORFS), the open reference flow that `cargo xtask bench corpus pnr --flow orfs` runs
# with the OpenROAD of `nix/openroad.nix`. Commit d4559fcdd0b460bada482e3f91d36c3bbcf0587c of
# The-OpenROAD-Project/OpenROAD-flow-scripts (master on 2026-10-28): the first master commit
# whose `tools/OpenROAD` submodule (98c6045c) is not older than the OpenROAD pin; the 61
# OpenROAD commits between the two touch routing, IR drop, multi-bit flops and the timer
# update, none of the floorplan and placement commands ORFS calls. BSD-3-Clause (`LICENSE_BUILD_RUN_SCRIPTS`);
# the platform files carry their own licences. Only the flow Makefile, its scripts and
# utilities, the files all platforms share (`platforms/common`, which synthesis reads), the
# `asap7`, `sky130hd` and `sky130hs` platforms and the design configurations the project ships
# for `asap7` and `sky130hd` (`flow/designs/<platform>/<design>/config.mk` and its constraint
# file; read, never run) are fetched (`sky130hd` links its extraction rules
# from `sky130hs`) (sparse checkout in cone
# mode, which also keeps the files of the parent folders; no submodules). `SC_ORFS` points
# at it; the files are read unmodified.
{ fetchFromGitHub }:
fetchFromGitHub {
  owner = "The-OpenROAD-Project";
  repo = "OpenROAD-flow-scripts";
  rev = "d4559fcdd0b460bada482e3f91d36c3bbcf0587c";
  sparseCheckout = [
    "flow/scripts"
    "flow/util"
    "flow/platforms/common"
    "flow/platforms/asap7"
    "flow/platforms/sky130hd"
    "flow/platforms/sky130hs"
    "flow/designs/asap7"
    "flow/designs/sky130hd"
  ];
  hash = "sha256-OaxmILNoEJlso94obZ7GYx+RkCv5HFs81KI636B/xnA=";
}
