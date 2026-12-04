# The ASAP7 transistor data of `cargo xtask bench timing-spice`: the extracted transistor
# netlists of the three Vt classes (R, L, SL), the typical model card and the BSIM-CMG
# compact model of the card's own version, compiled to an OSDI library for ngspice.
# Sources, all read unmodified except for the patch below:
# - `CDL/xAct3D_extracted/asap7sc7p5t_28_{R,L,SL}.sp` of The-OpenROAD-Project/asap7sc7p5t_28
#   at 97f13d43256d3c43e76688d90e6d4f708669351c (BSD-3-Clause, `LICENSE` of the repository);
# - `models/hspice/7nm_TT_160803.pm` of The-OpenROAD-Project/asap7_pdk_r1p7 at
#   58d72c9d291e186a77468586ab0c43d8a21eda6a (BSD-3-Clause, `LICENSE` of the repository);
# - the Verilog-A of BSIM-CMG 107.0.0 (released 2013-07-12, University of California; the
#   "nondisclosure statement" in the header of `bsimcmg.va` allows use, copying, modification
#   and redistribution under four conditions, and is copied to `licences/`). The card is a
#   version 107 card: the 111 module gives a weaker transistor in moderate inversion on the same
#   card (Id at Vg 0.35 V of the R-class NMOS: 8.64 uA with 107, 6.30 uA with 111).
# The module is patched at build time for OpenVAF and the card: `L` and `NFIN` are marked
# instance parameters, and the lower bound of `EOTACC` goes from 0.1n to 0.05n (the card's
# 1e-10 is rejected by float rounding at the old bound). OpenVAF (`openvaf` of nixpkgs, the
# OpenVAF-Reloaded fork) is a build input of this package only; no shell gets it.
# Layout of the output: `netlists/asap7sc7p5t_28_{R,L,SL}.sp`, `models/7nm_TT_160803.pm`,
# `bsimcmg.osdi` and `licences/`. Only the `ref` shell uses it (`SC_ASAP7_SPICE`).
{ fetchurl, runCommand, openvaf, stdenv, gnutar, gzip }:
let
  cells = "https://raw.githubusercontent.com/The-OpenROAD-Project/asap7sc7p5t_28/97f13d43256d3c43e76688d90e6d4f708669351c";
  pdk = "https://raw.githubusercontent.com/The-OpenROAD-Project/asap7_pdk_r1p7/58d72c9d291e186a77468586ab0c43d8a21eda6a";
  netlist = class: hash: fetchurl {
    url = "${cells}/CDL/xAct3D_extracted/asap7sc7p5t_28_${class}.sp";
    inherit hash;
  };
  netlists = {
    R = netlist "R" "sha256-sz2dHHLHoA4YSiPwiG06V0jvFecEFmNCf14in3ts90I=";
    L = netlist "L" "sha256-two0OtmxLq7/v25UH9Ay5e9CPeA7zZy5T8utSLLhQbk=";
    SL = netlist "SL" "sha256-uTbrCsY8H9sOMwVZXFz19Xyh5I4iRxn3QOx1LNAiDvA=";
  };
  models = fetchurl {
    url = "${pdk}/models/hspice/7nm_TT_160803.pm";
    hash = "sha256-aEcI7sD31ZYL4d9qBF3oEcjdLWsOHtfQ+AWj9pfyYvw=";
  };
  cellsLicence = fetchurl {
    url = "${cells}/LICENSE";
    hash = "sha256-b2JE/dcrhlCvRT9ZYtAdzpR+b810o5GkDi74Ywaamlk=";
  };
  pdkLicence = fetchurl {
    url = "${pdk}/LICENSE";
    hash = "sha256-3wwEt2M6AMA3MQ6bfuZtd+3rnFviOHmjutRJ9b7BQPY=";
  };
  cmg = fetchurl {
    url = "https://www.bsim.berkeley.edu/BSIMCMG/BSIMCMG107.0.0_20130712.tar.gz";
    hash = "sha256-MV+hz21SZIuVrP2w2RJ2BcUcRuu3Lgc/Rw0hZN63dZ0=";
  };
in
runCommand "asap7-spice" { nativeBuildInputs = [ openvaf stdenv.cc gnutar gzip ]; } ''
  mkdir -p $out/netlists $out/models $out/licences
  cp ${netlists.R} $out/netlists/asap7sc7p5t_28_R.sp
  cp ${netlists.L} $out/netlists/asap7sc7p5t_28_L.sp
  cp ${netlists.SL} $out/netlists/asap7sc7p5t_28_SL.sp
  cp ${models} $out/models/7nm_TT_160803.pm
  cp ${cellsLicence} $out/licences/asap7sc7p5t_28.LICENSE
  cp ${pdkLicence} $out/licences/asap7_pdk_r1p7.LICENSE
  mkdir src
  tar xzf ${cmg} -C src code README.txt
  cp src/code/bsimcmg.va $out/licences/BSIMCMG107.bsimcmg.va
  cp src/README.txt $out/licences/BSIMCMG107.README.txt
  chmod -R u+w src
  body=src/code/bsimcmg_body.include
  sed -i \
    -e 's|^parameter real L  |(* type="instance" *) parameter real L  |' \
    -e 's|^parameter real NFIN  |(* type="instance" *) parameter real NFIN  |' \
    -e 's|EOTACC    =  EOT from \[0.1n:inf);|EOTACC    =  EOT from [0.05n:inf);|' \
    $body
  # The patch must have taken: three lines changed, no more.
  test "$(grep -c 'type="instance"' $body)" = 2
  grep -q 'EOT from \[0.05n:inf);' $body
  cd src/code
  openvaf-r --target_cpu generic bsimcmg.va -o $out/bsimcmg.osdi
  chmod -R a-w $out
''
