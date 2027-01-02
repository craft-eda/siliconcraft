# The interconnect model files of open kits (`*.fmodel`), made with a field solver from the published
# process data: craft-eda/open-tech. Each file names its sources and the licence of them; that
# repository has the licences, the notices and what is known of the accuracy. Each file is fetched
# alone with its checksum from `SHA256SUMS` there, so another text in that repository changes nothing
# here. The output holds the files by their names. `SC_OPEN_TECH` points at it. The pages on the
# interconnect rule and on the extraction link `ACCURACY.md` at this commit: change them together.
{ fetchurl, runCommand }:
let
  rev = "647adb91ab8c510e443147b09b7947c4a135b892";
  model = name: sha256: {
    inherit name;
    file = fetchurl {
      url = "https://raw.githubusercontent.com/craft-eda/open-tech/${rev}/${name}";
      inherit sha256;
    };
  };
  models = [
    (model "asap7.fmodel" "2cb70c67d078233f266953b3c0a8492d1060041da449747c40783fe2bddeeaec")
    (model "gf180mcuD.fmodel" "92d69a1032889d182a3120be59a5414c74677880824cbef378e5274f4a8ca69d")
    (model "icsprout55.fmodel" "82468eba7b82c6a1b2817c05c130275201c1eca9a0c2b48c5db7e12d6c29155b")
    (model "ihp-sg13cmos5l.fmodel" "ffa57c185c320c708bef49b10402d9282c995c5c656f87ab4afb9fa7ad3498c3")
    (model "ihp-sg13g2.fmodel" "fc627809459339a1e49887ef2db8107efae5a0f8d71c6e1dc15cd7ae93a77f81")
    (model "sky130.fmodel" "342e4b7e6679bd79cb7e4c81c76503e2cd5d5a4741ae0b768523346974adb527")
  ];
in
runCommand "open-tech" { } ''
  mkdir -p $out
  ${builtins.concatStringsSep "\n" (map (m: "cp ${m.file} $out/${m.name}") models)}
  chmod 0444 $out/*
''
