# The sky130_fd_sc_hd standard-cell library at the TT 025C 1v80 corner, with the SS 100C 1v60
# and FF n40C 1v95 Liberty files for the corner runs.
# Source: fossi-foundation/skywater-pdk-libs-sky130_fd_sc_hd at commit
# 9cb2d7cb8ed4619094263614039a61b6b2d22a88 (Apache-2.0). The old google/ repository
# is archived and ships no `.lib` files. Only the Liberty file, the nominal tech LEF
# and the per-cell LEF files are fetched, because the full tree is about 400 MB and
# the sparse fetch is about 16 MB. The `.magic.lef` variants are left out.
# The output holds the Liberty files, the tech LEF and `cells/<cell>.lef`.
# `SC_SKY130_HD` points at it.
{ fetchFromGitHub, runCommand }:
let
  src = fetchFromGitHub {
    owner = "fossi-foundation";
    repo = "skywater-pdk-libs-sky130_fd_sc_hd";
    rev = "9cb2d7cb8ed4619094263614039a61b6b2d22a88";
    sparseCheckout = [
      "/timing/sky130_fd_sc_hd__tt_025C_1v80.lib"
      "/timing/sky130_fd_sc_hd__ss_100C_1v60.lib"
      "/timing/sky130_fd_sc_hd__ff_n40C_1v95.lib"
      "/tech/sky130_fd_sc_hd__nom.tlef"
      "/cells/*/sky130_fd_sc_hd__*.lef"
      "!/cells/*/*.magic.lef"
    ];
    nonConeMode = true;
    hash = "sha256-9uXkXfzXQBp70azyZ/ZxQbPDJAKR3/mm7l5kn5HkY+E=";
  };
in
runCommand "sky130-fd-sc-hd-tt" { } ''
  mkdir -p $out/cells
  cp ${src}/timing/sky130_fd_sc_hd__tt_025C_1v80.lib $out/
  cp ${src}/timing/sky130_fd_sc_hd__ss_100C_1v60.lib $out/
  cp ${src}/timing/sky130_fd_sc_hd__ff_n40C_1v95.lib $out/
  cp ${src}/tech/sky130_fd_sc_hd__nom.tlef $out/
  cp ${src}/cells/*/*.lef $out/cells/
  chmod 0444 $out/*.lib $out/*.tlef $out/cells/*.lef
''
