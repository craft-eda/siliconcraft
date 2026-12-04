# The ASAP7 transistor data of `cargo xtask bench timing-spice`: the extracted transistor
# netlists of the three Vt classes (R, L, SL), the typical model card and the BSIM-CMG
# compact model compiled to an OSDI library for ngspice.
# Sources, all read unmodified:
# - `CDL/xAct3D_extracted/asap7sc7p5t_28_{R,L,SL}.sp` of The-OpenROAD-Project/asap7sc7p5t_28
#   at 97f13d43256d3c43e76688d90e6d4f708669351c (BSD-3-Clause, `LICENSE` of the repository);
# - `models/hspice/7nm_TT_160803.pm` of The-OpenROAD-Project/asap7_pdk_r1p7 at
#   58d72c9d291e186a77468586ab0c43d8a21eda6a (BSD-3-Clause, `LICENSE` of the repository);
# - the Verilog-A of BSIM-CMG (`integration_tests/BSIMCMG`, version 111.0.0, Educational
#   Community License 2.0) of OpenVAF/OpenVAF-Reloaded at de3a3905fcbe591dc413b42909b1010cb68b40ec,
#   compiled at build time by the `openvaf` of nixpkgs (the OpenVAF-Reloaded fork). OpenVAF is a
#   build input of this package only; no shell gets it.
# Layout of the output: `netlists/asap7sc7p5t_28_{R,L,SL}.sp`, `models/7nm_TT_160803.pm`,
# `bsimcmg.osdi` and `licences/` (the three licence texts and the BSIM-CMG notice). Only the
# `ref` shell uses it (`SC_ASAP7_SPICE`).
{ fetchurl, fetchFromGitHub, runCommand, openvaf, stdenv }:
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
  cmg = fetchFromGitHub {
    owner = "OpenVAF";
    repo = "OpenVAF-Reloaded";
    rev = "de3a3905fcbe591dc413b42909b1010cb68b40ec";
    sparseCheckout = [ "/integration_tests/BSIMCMG" ];
    hash = "sha256-vyKHXFpxcLaLkLGvhNo76es9FlieseWD0jhY2TM/U5Y=";
  };
in
runCommand "asap7-spice" { nativeBuildInputs = [ openvaf stdenv.cc ]; } ''
  mkdir -p $out/netlists $out/models $out/licences
  cp ${netlists.R} $out/netlists/asap7sc7p5t_28_R.sp
  cp ${netlists.L} $out/netlists/asap7sc7p5t_28_L.sp
  cp ${netlists.SL} $out/netlists/asap7sc7p5t_28_SL.sp
  cp ${models} $out/models/7nm_TT_160803.pm
  cp ${cellsLicence} $out/licences/asap7sc7p5t_28.LICENSE
  cp ${pdkLicence} $out/licences/asap7_pdk_r1p7.LICENSE
  cp ${cmg}/integration_tests/BSIMCMG/LICENSE.txt $out/licences/BSIMCMG.LICENSE.txt
  cp ${cmg}/integration_tests/BSIMCMG/NOTICE.txt $out/licences/BSIMCMG.NOTICE.txt
  cd ${cmg}/integration_tests/BSIMCMG
  openvaf-r --target_cpu generic bsimcmg.va -o $out/bsimcmg.osdi
  chmod -R a-w $out
''
