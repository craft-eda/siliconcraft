# The best-known LUT-6 netlists of the EPFL combinational benchmark suite: the folder
# `best_results/size` (one BLIF file per circuit, written as `.names` tables) and the table
# `best_results/README.md` that names the author and method of each file, at the same commit as
# `nix/epfl.nix` (lsils/benchmarks, MIT, `LICENSE`). Read by `bench corpus synth --corpus epfl
# --best`. `SC_EPFL_BEST` points at the output, which keeps the repository layout.
{ fetchFromGitHub }:
fetchFromGitHub {
  owner = "lsils";
  repo = "benchmarks";
  rev = "82d8cc6910419298e713a46644ed59fd3df53038";
  sparseCheckout = [
    "/LICENSE"
    "/best_results/README.md"
    "/best_results/size/*.blif"
  ];
  nonConeMode = true;
  hash = "sha256-lEAJugw2VBVadKBPaE2Pzin2cEQWtEOZbVHXqMuXB+0=";
}
