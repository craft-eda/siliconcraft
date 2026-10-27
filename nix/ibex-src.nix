# The Ibex RISC-V core (lowRISC/ibex) at commit a896ef22777a40ad3f5a2a3b97fecd5116480c4c
# (Apache-2.0, `LICENSE`), for the RTL frontend corpus (`bench/frontend/ibex.toml`). Only the
# core RTL, the shared primitives it uses and the coverage macro header are fetched. The
# output keeps the repository layout. `SC_IBEX` points at it.
{ fetchFromGitHub }:
fetchFromGitHub {
  owner = "lowRISC";
  repo = "ibex";
  rev = "a896ef22777a40ad3f5a2a3b97fecd5116480c4c";
  sparseCheckout = [
    "/LICENSE"
    "/rtl"
    "/vendor/lowrisc_ip/ip/prim/rtl"
    "/vendor/lowrisc_ip/ip/prim_generic/rtl"
    "/vendor/lowrisc_ip/dv/sv/dv_utils/dv_fcov_macros.svh"
  ];
  nonConeMode = true;
  hash = "sha256-BXuEVX8OC6FNZsbEiL3mlr3gYnh165QSuAgZ11U75Ig=";
}
