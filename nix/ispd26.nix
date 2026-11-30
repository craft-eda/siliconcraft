# The public ISPD 2026 post-placement buffering and sizing contest benchmarks that we read:
# aes_cipher_top, aes_cipher_top_v2, jpeg_encoder and jpeg_encoder_v2 (ASAP7, placed).
# Source page: https://vlsicad.ucsd.edu/ISPD26-Contest/ispd26.html, fetched 2026-11-30.
# Terms: the download pages state no licence; we treat the files like the rest of the contest
# (BSD-3-Clause, see `nix/asap7-ispd26.nix`). The sha256 values were taken from the
# downloaded archives. The benchmarks are never copied into the repository.
# Output: $out/<name>/{contest.v,contest.def,contest.sdc,node.csv,nets.csv}. The archives hold
# one folder `TCP_<period>_UTIL_<utilisation>` per design; its files are put one level up.
{
  lib,
  stdenvNoCC,
  fetchurl,
}:
let
  base = "https://vlsicad.ucsd.edu/ISPD26-Contest/Benchmarks";
  benchmarks = {
    aes_cipher_top.hash = "sha256-bKrXuVWHhfaiKaoDXAH+nz2QOccTqkVl5BDFMpiOHoM=";
    aes_cipher_top_v2.hash = "sha256-Bo/6NWOblXQgeOVogv+wvytLjIwgpgrn6AhfMCXWsGw=";
    jpeg_encoder.hash = "sha256-GgYxmEOj5+8bLUo7f9EAyKjj54QasUYwtCwDmS8zD2Y=";
    jpeg_encoder_v2.hash = "sha256-F6DQg7N2gIaZvZhyK5ry9jONYCqnmRy6z8YqmCch4MA=";
  };
  archives = lib.mapAttrs (
    name: b:
    fetchurl {
      url = "${base}/${name}.tar.gz";
      inherit (b) hash;
    }
  ) benchmarks;
in
stdenvNoCC.mkDerivation {
  name = "ispd26";
  dontUnpack = true;
  installPhase = ''
    mkdir -p $out
    ${lib.concatStrings (
      lib.mapAttrsToList (name: src: ''
        work=$(mktemp -d)
        tar -xzf ${src} -C $work
        mkdir -p $out/${name}
        dir=$(dirname "$(find $work -name contest.def | head -n1)")
        for f in contest.v contest.def contest.sdc node.csv nets.csv; do
          cp "$dir/$f" $out/${name}/$f
        done
      '') archives
    )}
  '';
}
