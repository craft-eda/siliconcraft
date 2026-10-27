# The ISPD 2005 contest scripts `hpwl.pl` (half-perimeter wirelength) and `legal2.pl`
# (legality check), written by Gi-Joon Nam in 2005.
# Source page: https://www.ispd.cc/contests/05/contest.htm, fetched 2026-10-27.
# Terms: the page and the scripts state no licence or usage terms and publish no
# checksums; the sha256 values below were taken from the downloaded files. The scripts are
# never copied into the repository and never shipped. Only `cargo xtask` runs them, as
# `perl` processes, in `nix develop .#bench`.
# Output: $out/hpwl.pl and $out/legal2.pl, decompressed.
{
  stdenvNoCC,
  fetchurl,
}:
let
  base = "https://www.ispd.cc/contests/05/ispd05-contest";
  # Raw capture of the same file in the Internet Archive, used if the contest page is down.
  mirror = "https://web.archive.org/web/2024id_/${base}";
  hpwl = fetchurl {
    urls = [
      "${base}/hpwl.pl.gz"
      "${mirror}/hpwl.pl.gz"
    ];
    hash = "sha256-b4n+/mXr6fHuli5pRFg7DMc1JBeZRzRQ5TLawFUESCE=";
  };
  legal2 = fetchurl {
    urls = [
      "${base}/legal2.pl.gz"
      "${mirror}/legal2.pl.gz"
    ];
    hash = "sha256-1iGdOBHG5f+yJl2B8I4XRBvFdKAIylJ6r/2lIMtZQCg=";
  };
in
stdenvNoCC.mkDerivation {
  name = "ispd2005-scripts";
  dontUnpack = true;
  installPhase = ''
    mkdir -p $out
    gzip -dc ${hpwl} > $out/hpwl.pl
    gzip -dc ${legal2} > $out/legal2.pl
  '';
}
