# The `siliconcraft` command line (package `siliconcraft`), built from the workspace with the compiler
# of the pinned nixpkgs. It carries no worker or tool: the steps that need the slang or GHDL
# worker or the equivalence tools read them from `SC_WORKERS` and `SC_EQUIV_TOOLS` (the `synth`
# shell sets both). The git dependencies of `Cargo.lock` are fetched with `builtins.fetchGit`.
{ lib, rustPlatform }:
rustPlatform.buildRustPackage {
  pname = "siliconcraft";
  version = "0.0.0";
  src = lib.cleanSource ../.;
  cargoLock = {
    lockFile = ../Cargo.lock;
    allowBuiltinFetchGit = true;
  };
  cargoBuildFlags = [ "-p" "siliconcraft" ];
  doCheck = false;
  meta = {
    description = "Physical-aware synthesis and place and route";
    homepage = "https://docs.craft-eda.org";
    license = lib.licenses.asl20;
    mainProgram = "siliconcraft";
  };
}
