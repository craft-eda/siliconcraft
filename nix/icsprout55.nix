# The ICsprout55 55 nm open PDK of openecos-projects/icsprout55-pdk (Apache-2.0) at commit
# c8af27462417697b366abfd0d438295e0a8517e6: the technology LEF `N551P6M_ecos.lef` (the digital
# flow one: it has the wire capacitance and the implant layers the cell LEF files use), the LEF
# files of the three 9-track basic cell libraries (HVT, SVT, LVT), and the I/O cell LEF files
# (GPIO and pad) with the I/O Liberty file of the TT corner (core 1.20 V, I/O 3.30 V, 25 C). The
# cell Liberty files are only in the release assets of `v2-2026.10.28` (about 185 MB each, 16
# corners): only the TT 1.20 V 25 C file of each Vt class is kept, and the archive itself is not
# kept (it is unpacked in `postFetch`). The PDK also has the other technology LEF
# (`N551P6M.lef`, no capacitance) and Verilog models of the cells; no step reads them, so they
# are not fetched. The CCS, GDS, analog and documentation archives are not fetched either. The
# output holds the files by their names (`<Vt>/` folders for the cell files, `io/` for the I/O
# files, `tech/` for the technology LEF). `SC_ICS55` points at it.
{ lib, fetchFromGitHub, fetchurl, runCommand, bzip2, gnutar }:
let
  src = fetchFromGitHub {
    owner = "openecos-projects";
    repo = "icsprout55-pdk";
    rev = "c8af27462417697b366abfd0d438295e0a8517e6";
    sparseCheckout = [
      "/LICENSE"
      "/prtech/techLEF/N551P6M_ecos.lef"
      "/IP/IO/lef"
      "/IP/IO/liberty/ic055l_gpio3p3v_cdg_tt_v1p20_v3p30_25c_nldm.lib"
      "/IP/STD_cell/ICsprout55_SC9T_BASIC_HVT/lef"
      "/IP/STD_cell/ICsprout55_SC9T_BASIC_SVT/lef"
      "/IP/STD_cell/ICsprout55_SC9T_BASIC_LVT/lef"
    ];
    nonConeMode = true;
    hash = "sha256-Pe33j8JK/MT8rTaIVYev52ptDLEKRa6026PK6IN9Z1k=";
  };
  release = "https://github.com/openecos-projects/icsprout55-pdk/releases/download/v2-2026.10.28";
  # The TT 1.20 V 25 C Liberty file of one Vt class, unpacked from the release asset; the hash
  # is that of the unpacked file.
  tt = vt: hash: fetchurl {
    url = "${release}/ICsprout55_SC9T_BASIC_${vt}_liberty_nldm.tar.bz2";
    inherit hash;
    downloadToTemp = true;
    recursiveHash = true;
    nativeBuildInputs = [ bzip2 gnutar ];
    postFetch = ''
      mkdir $out
      tar -xjf $downloadedFile -C $out --strip-components=1 \
        liberty/ICsprout55_9T${vt}_tt_v1p2_25c_basic_nldm.lib
    '';
  };
  hvt = tt "HVT" "sha256-SW83MEtcvViYgYKOpfIsNS8h9bn2XT9QkM6IztWWBj8=";
  lvt = tt "LVT" "sha256-IVRrarJc9efJUXA+wzdo2557jPvKkRHwiDfYoVP0XxM=";
  svt = tt "SVT" "sha256-fGn6bd4FinXCpPFMSYF3bqi89j8lzD0aCGjCq2UU5jc=";
in
runCommand "icsprout55" { } ''
  mkdir -p $out/tech $out/io
  cp ${src}/LICENSE $out/
  cp ${src}/prtech/techLEF/*.lef $out/tech/
  cp ${src}/IP/IO/lef/*.lef ${src}/IP/IO/liberty/*.lib $out/io/
  for vt in HVT SVT LVT; do
    mkdir -p $out/$vt
    cp ${src}/IP/STD_cell/ICsprout55_SC9T_BASIC_$vt/lef/*.lef $out/$vt/
  done
  cp ${hvt}/*.lib $out/HVT/
  cp ${svt}/*.lib $out/SVT/
  cp ${lvt}/*.lib $out/LVT/
  find $out -type f -exec chmod 0444 {} +
  find $out -type d -exec chmod 0555 {} +
''
