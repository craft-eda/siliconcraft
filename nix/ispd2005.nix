# The ISPD 2005 placement contest benchmarks (adaptec1 to adaptec4, bigblue1 to bigblue4).
# Source page: https://www.ispd.cc/contests/05/contest.htm, fetched 2026-10-26.
# Terms: the page states no licence or usage terms and publishes no checksums; the
# sha256 values below were taken from the downloaded archives. The page's only notice
# concerns the posted contest solutions, not the benchmarks. The benchmarks are never
# copied into the repository.
# Output: $out/<name>/<name>.{aux,nodes,nets,wts,pl,scl}, decompressed.
{
  lib,
  stdenvNoCC,
  fetchurl,
}:
let
  base = "http://www.ispd.cc/contests/05/ispd05-contest";
  # adaptec1 and adaptec3 are listed at the contest root, the others under benchmarks/.
  benchmarks = {
    adaptec1 = {
      url = "${base}/adaptec1.tar.gz";
      hash = "sha256-tpTe3+Fb/6fLkt++4LwRkG9dM00hH1HYLQrB7/tsCgg=";
    };
    adaptec2 = {
      url = "${base}/benchmarks/adaptec2.tar.gz";
      hash = "sha256-5ae8DjQ6l/PZ06HIcWNqS1Haf2TucdLwTn2ylWVaCaI=";
    };
    adaptec3 = {
      url = "${base}/adaptec3.tar.gz";
      hash = "sha256-ndyPMEC9XQhgnS/0OUhMPI44lu3Zxz5TCUd6IoTx7a4=";
    };
    adaptec4 = {
      url = "${base}/benchmarks/adaptec4.tar.gz";
      hash = "sha256-yolLz5Os5ZmN05OmttXyQNPGlRWc3GKrBVuO33DvRqs=";
    };
    bigblue1 = {
      url = "${base}/benchmarks/bigblue1.tar.gz";
      hash = "sha256-0qen3xMkLcKfgR3ujL5NjNNLzmtQIJnvF2o9X3WVqJ0=";
    };
    bigblue2 = {
      url = "${base}/benchmarks/bigblue2.tar.gz";
      hash = "sha256-N0jhM2dXiwFEJDePtEHIkIbBEXcPg171tK/DYB4oMW0=";
    };
    bigblue3 = {
      url = "${base}/benchmarks/bigblue3.tar.gz";
      hash = "sha256-ND0MOgbq4ZXZL97RXcjIxpl9uNx2/x2o2cMeVruSeJI=";
    };
    bigblue4 = {
      url = "${base}/benchmarks/bigblue4.tar.gz";
      hash = "sha256-r9SJ9EDTMjtkO6q5CCyMm0DzUO9ILVjmzlLkMcZvbbo=";
    };
  };
  archives = lib.mapAttrs (_: fetchurl) benchmarks;
in
stdenvNoCC.mkDerivation {
  name = "ispd2005";
  dontUnpack = true;
  installPhase = ''
    mkdir -p $out
    ${lib.concatStrings (
      lib.mapAttrsToList (name: src: ''
        work=$(mktemp -d)
        tar -xzf ${src} -C $work
        mkdir -p $out/${name}
        for ext in aux nodes nets wts pl scl; do
          f=$(find $work -name "${name}.$ext.gz" | head -n1)
          gzip -dc "$f" > $out/${name}/${name}.$ext
        done
      '') archives
    )}
  '';
}
