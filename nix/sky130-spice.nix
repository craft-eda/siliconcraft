# The sky130 transistor data of `cargo xtask bench spice`: the transistor netlists of the
# sky130_fd_sc_hd cells and the typical models of the two transistors they use.
# Sources: fossi-foundation/skywater-pdk-libs-sky130_fd_sc_hd at the commit of `nix/sky130.nix`
# and fossi-foundation/skywater-pdk-libs-sky130_fd_pr (Apache-2.0). Only these files are fetched,
# in the folder layout of the repositories: `$out/sc_hd/cells/<kind>/<cell>.spice`,
# `$out/pr/cells/<device>/` and `$out/pr/models/parameters/lod.spice`. Only the `ref` shell uses it.
{ fetchFromGitHub, runCommand }:
let
  cells = fetchFromGitHub {
    owner = "fossi-foundation";
    repo = "skywater-pdk-libs-sky130_fd_sc_hd";
    rev = "9cb2d7cb8ed4619094263614039a61b6b2d22a88";
    sparseCheckout = [ "/cells/*/*.spice" ];
    nonConeMode = true;
    hash = "sha256-D8XlAqV9DNLoEpmepXwsTgbsWIPRUUTf9oog0EHvVq4=";
  };
  prims = fetchFromGitHub {
    owner = "fossi-foundation";
    repo = "skywater-pdk-libs-sky130_fd_pr";
    rev = "29b55153fd9f4badef05a02667184b81789d1f61";
    sparseCheckout = [
      "/cells/nfet_01v8/sky130_fd_pr__nfet_01v8__tt.pm3.spice"
      "/cells/nfet_01v8/sky130_fd_pr__nfet_01v8__mismatch.corner.spice"
      "/cells/pfet_01v8_hvt/sky130_fd_pr__pfet_01v8_hvt__tt.pm3.spice"
      "/cells/pfet_01v8_hvt/sky130_fd_pr__pfet_01v8_hvt__mismatch.corner.spice"
      "/models/parameters/lod.spice"
    ];
    nonConeMode = true;
    hash = "sha256-PYWPYyvv6SFYn7EdCnBG5+LExxxnQeXkdn5MTLupQgA=";
  };
in
runCommand "sky130-spice" { } ''
  mkdir -p $out
  cp -r ${cells} $out/sc_hd
  cp -r ${prims} $out/pr
  chmod -R a-w $out
''
