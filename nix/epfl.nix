# The EPFL combinational benchmark suite (lsils/benchmarks, MIT, `LICENSE`) at the head of
# 2026-10-27, commit 82d8cc6910419298e713a46644ed59fd3df53038, for the RTL frontend corpus
# (`bench/frontend/epfl.toml`). Only the Verilog files of the arithmetic and the random and
# control circuits are fetched, because the AIGER, BLIF and VHDL files are about 190 MB, and the
# AIGER files of six circuits (adder, bar, max, multiplier, priority, voter: 170 KB), the inputs of
# `cargo xtask oracle logic` (`bench/reference/logic/inputs.toml`).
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
    "/arithmetic/adder.aig"
    "/arithmetic/bar.aig"
    "/arithmetic/max.aig"
    "/arithmetic/multiplier.aig"
    "/random_control/priority.aig"
    "/random_control/voter.aig"
  ];
  nonConeMode = true;
  hash = "sha256-0Snt+hW9CuBEgZ7C/BY44yd6EVbY082WMGQF8lvuNLU=";
}
