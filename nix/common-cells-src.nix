# pulp-platform/common_cells at release v1.40.0, commit 1281545696eb3fcba50ec5b4275993476a3c710e
# (Solderpad Hardware License 0.51, `LICENSE`), for the RTL frontend corpus
# design `cdc-fifo-gray` (`bench/frontend/common-cells.toml`). Only the clock domain crossing FIFO, the
# cells it instantiates and the two headers it includes are fetched. The output keeps the
# repository layout. `SC_COMMON_CELLS` points at it.
{ fetchFromGitHub }:
fetchFromGitHub {
  owner = "pulp-platform";
  repo = "common_cells";
  rev = "1281545696eb3fcba50ec5b4275993476a3c710e";
  sparseCheckout = [
    "/LICENSE"
    "/src/cdc_fifo_gray.sv"
    "/src/sync.sv"
    "/src/binary_to_gray.sv"
    "/src/gray_to_binary.sv"
    "/src/spill_register.sv"
    "/src/spill_register_flushable.sv"
    "/include/common_cells/registers.svh"
    "/include/common_cells/assertions.svh"
  ];
  nonConeMode = true;
  hash = "sha256-HS6HfeD2EpzczAKp9jcTDfUDhA+A1f62jYpedgi4Pc4=";
}
