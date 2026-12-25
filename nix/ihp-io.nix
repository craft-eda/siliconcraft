# The I/O cells of the IHP sg13g2 platform of OpenROAD-flow-scripts, at commit
# d4559fcdd0b460bada482e3f91d36c3bbcf0587c (the pin of `nix/orfs.nix`, which does not fetch this
# platform): the technology LEF, the I/O cell LEF file, the bond pad LEF file and the six I/O
# Liberty files (typical, fast and slow corners, two supply pairs each; the dummy file is left out). The
# platform files carry the licence of the IHP Open PDK (Apache-2.0). Also the standard cell LEF
# file, the typical Liberty file of the standard cells (1.20 V, 25 C) and the three small
# floorplan scripts (`make_tracks.tcl`, `pdn.tcl`, `tapcell.tcl`) that the routed fixture of
# `cargo xtask bench antenna-compare` reads. Only these files are fetched, because the platform
# folder is about 97 MB. `SC_IHP_IO` points at the output, which
# holds the files by their names.
{ fetchFromGitHub, runCommand }:
let
  src = fetchFromGitHub {
    owner = "The-OpenROAD-Project";
    repo = "OpenROAD-flow-scripts";
    rev = "d4559fcdd0b460bada482e3f91d36c3bbcf0587c";
    sparseCheckout = [
      "/flow/platforms/ihp-sg13g2/lef/sg13g2_tech.lef"
      "/flow/platforms/ihp-sg13g2/lef/sg13g2_io.lef"
      "/flow/platforms/ihp-sg13g2/lef/bondpad_70x70.lef"
      "/flow/platforms/ihp-sg13g2/lef/sg13g2_stdcell.lef"
      "/flow/platforms/ihp-sg13g2/lib/sg13g2_stdcell_typ_1p20V_25C.lib"
      "/flow/platforms/ihp-sg13g2/make_tracks.tcl"
      "/flow/platforms/ihp-sg13g2/pdn.tcl"
      "/flow/platforms/ihp-sg13g2/tapcell.tcl"
      "/flow/platforms/ihp-sg13g2/lib/sg13g2_io_fast_*.lib"
      "/flow/platforms/ihp-sg13g2/lib/sg13g2_io_slow_*.lib"
      "/flow/platforms/ihp-sg13g2/lib/sg13g2_io_typ_*.lib"
    ];
    nonConeMode = true;
    hash = "sha256-QhUeverqn6ZbT2aZ9cQyU/BurGNC6gHlnjyqFqcmSqk=";
  };
in
runCommand "ihp-sg13g2-io" { } ''
  mkdir -p $out
  cp ${src}/flow/platforms/ihp-sg13g2/lef/*.lef $out/
  cp ${src}/flow/platforms/ihp-sg13g2/lib/*.lib $out/
  cp ${src}/flow/platforms/ihp-sg13g2/*.tcl $out/
  chmod 0444 $out/*
''
