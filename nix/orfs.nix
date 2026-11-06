# OpenROAD-flow-scripts (ORFS), the open reference flow that `cargo xtask bench ref-pnr` runs
# with the OpenROAD of `nix/openroad.nix`. Commit d4559fcdd0b460bada482e3f91d36c3bbcf0587c of
# The-OpenROAD-Project/OpenROAD-flow-scripts (master on 2026-10-28): the first master commit
# whose `tools/OpenROAD` submodule (98c6045c) is not older than the OpenROAD pin; the 61
# OpenROAD commits between the two touch routing, IR drop, multi-bit flops and the timer
# update, none of the floorplan and placement commands ORFS calls. BSD-3-Clause (`LICENSE_BUILD_RUN_SCRIPTS`);
# the platform files carry their own licences. Only the flow Makefile, its scripts and
# utilities and the `asap7` and `sky130hd` platforms are fetched (sparse checkout in cone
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
    "flow/platforms/asap7"
    "flow/platforms/sky130hd"
  ];
  hash = "sha256-2ORlXr7gt7jNjHR7NUYTVfMBPnCXFPCY8TFKIVhw6is=";
}
