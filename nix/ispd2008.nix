# The ISPD 2008 global routing contest benchmarks: adaptec1 to adaptec5 and newblue1 to newblue3
# (the ISPD 2007 set, under contests/07/rcontest/benchmark/) and bigblue1 to bigblue4 and
# newblue4 to newblue7 (contests/08/benchmark/).
# Source page: https://www.ispd.cc/contests/08/ispd08rc.html, fetched 2026-11-09.
# Terms: the page states no licence or usage terms and publishes no checksums; the sha256
# values below were taken from the downloaded files. The benchmarks are never copied into the
# repository.
# Output: $out/<name>.gr for each of the 16 designs, decompressed.
{
  lib,
  stdenvNoCC,
  fetchurl,
}:
let
  base = "http://www.ispd.cc/contests";
  benchmarks = {
    adaptec1 = {
      path = "07/rcontest/benchmark/adaptec1.capo70.3d.35.50.90";
      hash = "sha256-9rAaLyg4XUfCzekOGa1TKdltgL3Q3cNcl70G1ANWosk=";
    };
    adaptec2 = {
      path = "07/rcontest/benchmark/adaptec2.mpl60.3d.35.20.100";
      hash = "sha256-c/TzDpPVVtSCR4YMHZOIgGvfMj8V1kyT9bnbwFkynVg=";
    };
    adaptec3 = {
      path = "07/rcontest/benchmark/adaptec3.dragon70.3d.30.50.90";
      hash = "sha256-YEdcf0Pc2oqoi2rx7pUaAAaSk2pq2+mnnjmlfhAVTWU=";
    };
    adaptec4 = {
      path = "07/rcontest/benchmark/adaptec4.aplace60.3d.30.50.90";
      hash = "sha256-vMjFUbYSrhhetEnXGEbSIdYd198oRP/PBZzYu86FrEU=";
    };
    adaptec5 = {
      path = "07/rcontest/benchmark/adaptec5.mfar50.3d.50.20.100";
      hash = "sha256-Gge4669o7ShuwZXVG53do3U9n+Sd/8wKDkB8lJ3li1c=";
    };
    newblue1 = {
      path = "07/rcontest/benchmark/newblue1.ntup50.3d.30.50.90";
      hash = "sha256-NLvjMKP3d/EEfa2xpbdhK/rpK5uhYOfjk3up3V/izWI=";
    };
    newblue2 = {
      path = "07/rcontest/benchmark/newblue2.fastplace90.3d.50.20.100";
      hash = "sha256-p+FGrYBASmZ0ctBtrdM7VtghanjTLMW2tSnDt3NEnng=";
    };
    newblue3 = {
      path = "07/rcontest/benchmark/newblue3.kraftwerk80.3d.40.50.90";
      hash = "sha256-EPk2scrLYdoPGr/Kh07YB2yGeVr7mwz8ob9SUevwpCY=";
    };
    bigblue1 = {
      path = "08/benchmark/bigblue1.capo60.3d.50.10.100";
      hash = "sha256-3lvpwaor7ImvFxXrH+fXLoh2XYWu4dJSx0DLA3yPqf0=";
    };
    bigblue2 = {
      path = "08/benchmark/bigblue2.mpl60.3d.40.60.60";
      hash = "sha256-XjpLw1UkwgUHBuUB8zj1vRLbjcz+h0T3Dmx+EeD+KMo=";
    };
    bigblue3 = {
      path = "08/benchmark/bigblue3.aplace70.3d.50.10.90.m8";
      hash = "sha256-B4KZAhLNdSQzihDIoG1zPtfWn5N8MExO1G5ab1K/c0c=";
    };
    bigblue4 = {
      path = "08/benchmark/bigblue4.fastplace70.3d.80.20.80";
      hash = "sha256-0F5uF88+PycpjajhoLYnKktdzqro9hVHJlfhyGusiTs=";
    };
    newblue4 = {
      path = "08/benchmark/newblue4.mpl50.3d.40.10.95";
      hash = "sha256-ZID+ylTrhwd2RNujZGO/DMdBEBuZcsyqHEhgxNSWQsc=";
    };
    newblue5 = {
      path = "08/benchmark/newblue5.ntup50.3d.40.10.100";
      hash = "sha256-M0Xw6BYoDt0T18TRPOfFZSlNelKc/2qEMW0LohX0tig=";
    };
    newblue6 = {
      path = "08/benchmark/newblue6.mfar80.3d.60.10.100";
      hash = "sha256-A31Yu2yAzcuDD5bo3LHDfV0ETzQMLpBU5fzPCrFuUSc=";
    };
    newblue7 = {
      path = "08/benchmark/newblue7.kraftwerk70.3d.80.20.82.m8";
      hash = "sha256-ygDbGsPT1EN///sSuP6ezRhJXknYa6w2ETX8hwDGkQE=";
    };
  };
  archives = lib.mapAttrs (
    _: b:
    fetchurl {
      url = "${base}/${b.path}.gr.gz";
      hash = b.hash;
    }
  ) benchmarks;
in
stdenvNoCC.mkDerivation {
  name = "ispd2008";
  dontUnpack = true;
  installPhase = ''
    mkdir -p $out
    ${lib.concatStringsSep "\n" (
      lib.mapAttrsToList (name: src: ''
        gzip -dc ${src} > $out/${name}.gr
      '') archives
    )}
  '';
}
