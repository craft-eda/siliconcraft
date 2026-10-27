# The EPFL combinational benchmark suite (lsils/benchmarks, MIT, `LICENSE`) at the head of
# 2026-10-27, commit 82d8cc6910419298e713a46644ed59fd3df53038, for the RTL frontend corpus
# (`bench/frontend/epfl.toml`). Only the Verilog files of the arithmetic and the random and
# control circuits are fetched, because the AIGER, BLIF and VHDL files are about 190 MB.
# `SC_EPFL` points at the output, which keeps the repository layout.
{ fetchFromGitHub }:
fetchFromGitHub {
  owner = "lsils";
  repo = "benchmarks";
  rev = "82d8cc6910419298e713a46644ed59fd3df53038";
  sparseCheckout = [
    "/LICENSE"
    "/arithmetic/*.v"
    "/random_control/*.v"
  ];
  nonConeMode = true;
  hash = "sha256-6MNwvdfHRT9v1o3iz7czzFljgNkVB2V787vd/R/o4D0=";
}
