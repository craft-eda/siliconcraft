# The I/O cells of the IHP sg13g2 platform of OpenROAD-flow-scripts, at commit
# d4559fcdd0b460bada482e3f91d36c3bbcf0587c (the pin of `nix/orfs.nix`, which does not fetch this
# platform): the technology LEF, the I/O cell LEF file, the bond pad LEF file and the six I/O
# Liberty files (typical, fast and slow corners, two supply pairs each; the dummy file is left out). The
# platform files carry the licence of the IHP Open PDK (Apache-2.0). Only these files are
# fetched, because the platform folder is about 97 MB. `SC_IHP_IO` points at the output, which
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
      "/flow/platforms/ihp-sg13g2/lib/sg13g2_io_fast_*.lib"
      "/flow/platforms/ihp-sg13g2/lib/sg13g2_io_slow_*.lib"
      "/flow/platforms/ihp-sg13g2/lib/sg13g2_io_typ_*.lib"
    ];
    nonConeMode = true;
    hash = "sha256-1L8RRrzkwKhklBA+/dB2qwbptW1cK3HDz6k7ZSejMBQ=";
  };
in
runCommand "ihp-sg13g2-io" { } ''
  mkdir -p $out
  cp ${src}/flow/platforms/ihp-sg13g2/lef/*.lef $out/
  cp ${src}/flow/platforms/ihp-sg13g2/lib/*.lib $out/
  chmod 0444 $out/*
''
