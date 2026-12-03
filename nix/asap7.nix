# The ASAP7 7.5-track standard-cell library (asap7sc7p5t), TT corner, NLDM, in the three Vt
# classes R (RVT), L (LVT) and SL (SLVT) of one site.
# Source: The-OpenROAD-Project/asap7sc7p5t_28 at commit
# f970bd3c3292b79ae4d022a3ec80533534614066 (BSD-3-Clause, `LICENSE` of the
# repository, copied into the output). Only the TT NLDM Liberty archives of each class
# (AO, INVBUF, OA, SEQ, SIMPLE), the three 1x cell LEF files and the 1x tech LEF are
# fetched; the repository with GDS, QRC and the other corners is about 1 GB.
# The output holds the 15 Liberty files (unpacked, unmodified), `LICENSE`,
# `asap7_tech_1x_201209.lef` and `asap7sc7p5t_28_{R,L,SL}_1x_220121a.lef`. The class of a cell
# is not in these files except by the file it is in: the LEF files have no implant layers and
# the Liberty files no `threshold_voltage_group`.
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
    (lib "asap7sc7p5t_AO_LVT_TT_nldm_211120" "sha256-yqhPshnZkSo+Bk312JGG6Uhu3qhvc90P7ZuyEiDXiHA=")
    (lib "asap7sc7p5t_INVBUF_LVT_TT_nldm_220122" "sha256-yptHG3j39DekySDwWhE9E4z6w+24JMflgkAIkqmkm9A=")
    (lib "asap7sc7p5t_OA_LVT_TT_nldm_211120" "sha256-mTCXNejnYl66rQI5EblFb5JzWwjXYd/DdwbyZc55dVY=")
    (lib "asap7sc7p5t_SEQ_LVT_TT_nldm_220123" "sha256-rV+INxzyRpi8JMJsgBec5vUiaSOSXQ5IGdvn62gaLGM=")
    (lib "asap7sc7p5t_SIMPLE_LVT_TT_nldm_211120" "sha256-yZvkjZKcFFSpzZslwONr245F8XoFsVpf4XpvBB/HeqE=")
    (lib "asap7sc7p5t_AO_SLVT_TT_nldm_211120" "sha256-Y1ZVuYggR7VRWnFODb3jKcyQQyqzSWFxDfv8dmtMEr4=")
    (lib "asap7sc7p5t_INVBUF_SLVT_TT_nldm_220122" "sha256-s0KmCB0lq88X0dYNrYNGYZKA7pKg3DwEkxKF8xEgIKA=")
    (lib "asap7sc7p5t_OA_SLVT_TT_nldm_211120" "sha256-l1KEuK2Yyr/ATsh2/uTH1nN/S49ZXV3uiDRlA39yfOI=")
    (lib "asap7sc7p5t_SEQ_SLVT_TT_nldm_220123" "sha256-qXRGYPwKPGiYVMNWwQnT2cggEfMj6bhzpribZZdJqKg=")
    (lib "asap7sc7p5t_SIMPLE_SLVT_TT_nldm_211120" "sha256-tLVo9c2g1+Z1K7Wefah39/OlYUYfYokJ3b3Mef1rwIs=")
  ];
  cellLef = class: hash: fetchurl {
    url = "${base}/LEF/asap7sc7p5t_28_${class}_1x_220121a.lef";
    inherit hash;
  };
  cellLefs = {
    R = cellLef "R" "sha256-Q7aEVvUZSbWutylberhETow20lxgDpvGw+6dmusTygs=";
    L = cellLef "L" "sha256-Qq0qYXBuerN7k3FlF/QhDwBbMW5BVeuZMvnMzOSsMMo=";
    SL = cellLef "SL" "sha256-o7WU1XMQO0MjT9cxNzCIEDS1Wnddx/GS9kF0ZPNHmXw=";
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
runCommand "asap7sc7p5t-tt" { nativeBuildInputs = [ _7zz ]; } ''
  mkdir -p $out
  for a in ${builtins.concatStringsSep " " libs}; do
    7zz e -bd -o$out "$a"
  done
  cp ${cellLefs.R} $out/asap7sc7p5t_28_R_1x_220121a.lef
  cp ${cellLefs.L} $out/asap7sc7p5t_28_L_1x_220121a.lef
  cp ${cellLefs.SL} $out/asap7sc7p5t_28_SL_1x_220121a.lef
  cp ${techLef} $out/asap7_tech_1x_201209.lef
  cp ${licence} $out/LICENSE
  chmod 0444 $out/*
''
