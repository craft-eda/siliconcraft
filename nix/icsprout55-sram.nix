# Three SRAM macros of openecos-projects/ics55_ecos_sram for the ICsprout55 PDK: one release per
# configuration, each with the asset `<name>.tar.gz`. Kept per macro: the LEF file and the Liberty
# file of the TT 1.20 V 25 C corner (`*_tt1p2v25cctyp.lib`). The Verilog files exist in the
# asset and are not kept (no step reads them), nor are the other seven corners and the
# documentation. The repository names no licence, so the files are
# only fetched, never stored in this repository. The output holds the files by their names.
# `SC_ICS55_SRAM` points at it.
{ fetchurl, runCommand, gnutar, gzip }:
let
  base = "https://github.com/openecos-projects/ics55_ecos_sram/releases/download";
  macro = name: tag: sha256: {
    inherit name;
    tarball = fetchurl {
      url = "${base}/sram-v1-${tag}/${name}.tar.gz";
      inherit sha256;
    };
  };
  macros = [
    (macro "ics55_ecos_sram_1024x32_m4_vt2" "ff959f9a32f41559cf4a9fd51fe73dc6e77b5a4ea6d874b04f53b09f0e449fda" "876bac1e91ab8f789b0cce1a3876971efcd1dd22a26db3263be3fa139154b821")
    (macro "ics55_ecos_sram_64x28_m8_vt5" "ff6dd62a5360106981d334c662dc4701db63e44c4cc851020aae6bc8b8ea32a6" "34ca0790cd1fa1ff1637edb60061e36e6099d15a3f764cf905d1880001f711b6")
    (macro "ics55_ecos_sram_256x8_m32" "f4b0ba07898f38bdbf5e2200349febf706c9aa278e4123b7599bec61afc4b527" "7ff0c4a2cc275ce0f9d44a5f4aace74d98e70f3e594d18a38a1edec3994ec4ed")
  ];
in
runCommand "icsprout55-sram" { nativeBuildInputs = [ gnutar gzip ]; } ''
  mkdir -p $out
  ${builtins.concatStringsSep "\n" (map (m: ''
    tar -xzf ${m.tarball} -C $out --strip-components=1 \
      ${m.name}/lef ${m.name}/lib/${m.name}_tt1p2v25cctyp.lib
  '') macros)}
  mv $out/lef/*.lef $out/lib/*.lib $out/
  rmdir $out/lef $out/lib
  chmod 0444 $out/*
''
