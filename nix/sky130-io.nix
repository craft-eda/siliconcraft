# The sky130 I/O cells `sky130_ef_io` of RTimothyEdwards/open_pdks (Apache-2.0) at commit
# e7a6777d157a9d94c7ac757457b9e4309e9e9000: every LEF file and the Liberty files of the TT
# corner (VCCD 1.8 V, I/O supply 3.3 V) that go with a LEF file. The two stub Liberty files are
# left out: the analog one has cells without a LEF file, and the slice one is the fast corner
# (VCCD 1.95 V, I/O supply 5.5 V). The cells without a Liberty file (spacers, the pads that
# have no clamp) are read from their LEF file alone. Only these files are fetched; the folder
# also holds the GDS, SPICE and Verilog views. The output holds the LEF files, the
# Liberty files, `README` and `LICENSE`. `SC_SKY130_IO` points at it.
{ fetchFromGitHub, runCommand }:
let
  src = fetchFromGitHub {
    owner = "RTimothyEdwards";
    repo = "open_pdks";
    rev = "e7a6777d157a9d94c7ac757457b9e4309e9e9000";
    sparseCheckout = [
      "/LICENSE"
      "/sky130/custom/sky130_fd_io/README"
      "/sky130/custom/sky130_fd_io/lef/sky130_ef_io__*.lef"
      "/sky130/custom/sky130_fd_io/lib/sky130_ef_io__*_tt_025C_1v80_3v30*.lib"
    ];
    nonConeMode = true;
    hash = "sha256-1WsNf958Fyfj7IybXbE68HfB2TPvAeod/ew4DFNZzEQ=";
  };
in
runCommand "sky130-ef-io" { } ''
  mkdir -p $out
  cp ${src}/LICENSE ${src}/sky130/custom/sky130_fd_io/README $out/
  cp ${src}/sky130/custom/sky130_fd_io/lef/*.lef $out/
  cp ${src}/sky130/custom/sky130_fd_io/lib/*.lib $out/
  chmod 0444 $out/*
''
