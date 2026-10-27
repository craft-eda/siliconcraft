# The FLUTE lookup tables `POWV9.dat` and `POST9.dat` (potentially optimal wirelength vectors
# and Steiner trees up to degree 9) of The-OpenROAD-Project/OpenROAD at
# `src/stt/src/flt/etc`, at the commit pinned in `nix/openroad.nix`. BSD-3-Clause; the tables
# come from FLUTE 3.1 as received in FastRoute 4.1 (C. Chu, Y.-C. Wong, IEEE TCAD 27(1),
# 2008). The files are never committed. `crates/sc-timing/build.rs` embeds them into the
# binary at build time; `SC_FLUTE_TABLES` points at this output.
# Output: $out/POWV9.dat and $out/POST9.dat.
{
  stdenvNoCC,
  fetchurl,
}:
let
  rev = import ./openroad-rev.nix;
  base = "https://raw.githubusercontent.com/The-OpenROAD-Project/OpenROAD/${rev}/src/stt/src/flt/etc";
  powv = fetchurl {
    url = "${base}/POWV9.dat";
    hash = "sha256-h263/ZtuL5j8TlZ5VF99VjzzLdRP1LLEuXiTBmuztpk=";
  };
  post = fetchurl {
    url = "${base}/POST9.dat";
    hash = "sha256-IEVVMODrUsWwsEBeOuJcIPnx6a8A4qcCkBNuEkP5TQE=";
  };
in
stdenvNoCC.mkDerivation {
  name = "flute-tables";
  dontUnpack = true;
  installPhase = ''
    mkdir -p $out
    cp ${powv} $out/POWV9.dat
    cp ${post} $out/POST9.dat
  '';
}
