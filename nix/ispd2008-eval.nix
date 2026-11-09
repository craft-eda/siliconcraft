# The ISPD 2008 global routing contest evaluation script `eval2008.pl` (maintained by Cliff
# Sze, IBM; mostly by Philip Chong, Cadence), with its example files.
# Source page: https://www.ispd.cc/contests/08/ispd08rc.html (section "Evaluation Script",
# file eval2008.zip), fetched 2026-11-09.
# Terms: the page and the script state no licence or usage terms and publish no checksums; the
# sha256 value below was taken from the downloaded file. The script is never copied into the
# repository and never shipped. Only `cargo xtask` runs it, as a `perl` process, in
# `nix develop .#bench`.
# Output: $out/eval2008.pl and the example files 3d.txt, 3ds1.txt, 3ds2.txt, EXAMPLE.
{
  stdenvNoCC,
  fetchurl,
  unzip,
}:
stdenvNoCC.mkDerivation {
  name = "ispd2008-eval";
  src = fetchurl {
    url = "https://www.ispd.cc/contests/08/eval2008.zip";
    hash = "sha256-oz+2Z0DKicU/7vII4WoF9vIo1SyjHk5eo8dKmR1s9Yw=";
  };
  nativeBuildInputs = [ unzip ];
  dontUnpack = true;
  installPhase = ''
    mkdir -p $out
    unzip -j $src 'eval2008/*' -d $out
  '';
}
