# The ASAP7 7.5-track standard-cell library (asap7sc7p5t), RVT, TT corner, NLDM.
# Source: The-OpenROAD-Project/asap7sc7p5t_28 at commit
# f970bd3c3292b79ae4d022a3ec80533534614066 (BSD-3-Clause, `LICENSE` of the
# repository, copied into the output). Only the five RVT TT NLDM Liberty archives
# (AO, INVBUF, OA, SEQ, SIMPLE), the 1x cell LEF and the 1x tech LEF are fetched;
# the repository with GDS, QRC and the other corners is about 1 GB.
# The output holds the five Liberty files (unpacked, unmodified), `LICENSE`,
# `asap7_tech_1x_201209.lef` and `asap7sc7p5t_28_R_1x_220121a.lef`.
# `SC_ASAP7` points at it.
{ fetchurl, runCommand, _7zz }:
let
  base = "https://raw.githubusercontent.com/The-OpenROAD-Project/asap7sc7p5t_28/f970bd3c3292b79ae4d022a3ec80533534614066";
  lib = name: hash: fetchurl {
    url = "${base}/LIB/NLDM/${name}.lib.7z";
    inherit hash;
  };
  libs = [
    (lib "asap7sc7p5t_AO_RVT_TT_nldm_211120" "sha256-2OwsmPBwmBfPm/CKxr0zY7oIZ4m9vrnRA2s+Wy6lYEE=")
    (lib "asap7sc7p5t_INVBUF_RVT_TT_nldm_220122" "sha256-OAO7kDgLw5RF2xfS9gosU71Lr2Pd/7x0KreuZR3GSeA=")
    (lib "asap7sc7p5t_OA_RVT_TT_nldm_211120" "sha256-alIE+X/8JC6Zm6/t9d6V3AakliSSj5jbt7QVyeSS5ok=")
    (lib "asap7sc7p5t_SEQ_RVT_TT_nldm_220123" "sha256-4olbOwsy5NCqEOBMRltil+7FqOs2FQWO3IWV+usJQTg=")
    (lib "asap7sc7p5t_SIMPLE_RVT_TT_nldm_211120" "sha256-eMXlXsI57+CARYUy+fVd/1RXw85BRNjJ8rrBpIS2NMQ=")
  ];
  cellLef = fetchurl {
    url = "${base}/LEF/asap7sc7p5t_28_R_1x_220121a.lef";
    hash = "sha256-Q7aEVvUZSbWutylberhETow20lxgDpvGw+6dmusTygs=";
  };
  techLef = fetchurl {
    url = "${base}/techlef_misc/asap7_tech_1x_201209.lef";
    hash = "sha256-gwoDKBCwVNDcJGAcP1fIYHNGnmyc+wMUssguszWwIdI=";
  };
  licence = fetchurl {
    url = "${base}/LICENSE";
    hash = "sha256-b2JE/dcrhlCvRT9ZYtAdzpR+b810o5GkDi74Ywaamlk=";
  };
in
runCommand "asap7sc7p5t-rvt-tt" { nativeBuildInputs = [ _7zz ]; } ''
  mkdir -p $out
  for a in ${builtins.concatStringsSep " " libs}; do
    7zz e -bd -o$out "$a"
  done
  cp ${cellLef} $out/asap7sc7p5t_28_R_1x_220121a.lef
  cp ${techLef} $out/asap7_tech_1x_201209.lef
  cp ${licence} $out/LICENSE
  chmod 0444 $out/*
''
