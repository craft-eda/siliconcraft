# The PDK functional Verilog models of the sky130_fd_sc_hd cells and the user-defined primitives
# they include. `cargo xtask bench sec --model-check` takes the model of the
# sky130_fd_sc_hd__dlclkp_1 clock gate as the reference of the hand-written model in
# `bench/reference/models/`, and the ignored cell model checks of `xtask-stack`
# (`timing/cell_models.rs`) simulate the models against all of them. Source:
# fossi-foundation/skywater-pdk-libs-sky130_fd_sc_hd at the commit of `nix/sky130.nix`
# (Apache-2.0). Only the functional cell files and the primitives are fetched, in the folder
# layout of the repository so that the relative `include` of a cell file resolves:
# `cells/<cell>/` and `models/<primitive>/`.
{ fetchFromGitHub, runCommand }:
let
  src = fetchFromGitHub {
    owner = "fossi-foundation";
    repo = "skywater-pdk-libs-sky130_fd_sc_hd";
    rev = "9cb2d7cb8ed4619094263614039a61b6b2d22a88";
    sparseCheckout = [
      "/cells/*/sky130_fd_sc_hd__*.functional.v"
      "/models/*/*.v"
    ];
    nonConeMode = true;
    hash = "sha256-DD5s1F1JRKGfYAtYn9pTcHv8UjyoutFIJDkGWmjyA9o=";
  };
in
runCommand "sky130-fd-sc-hd-models" { } ''
  mkdir -p $out
  cp -r ${src}/cells ${src}/models $out/
  chmod -R u+w $out
  find $out -type f -exec chmod 0444 {} +
''
