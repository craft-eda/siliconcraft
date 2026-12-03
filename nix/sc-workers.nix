# The worker manifest `workers.json` (format 1) that `sc_worker::Workers::from_manifest`
# reads: the path, version and blake3 digest of each pinned worker. `SC_WORKERS` points at it.
#
# - `slang`: the slang worker of this repository.
# - `ghdl`: the GHDL worker of this repository.
# - `abc`: `yosys-abc`, the ABC that the Yosys 0.70 package carries (commit
#   `6c5104934c90eb3cdef9ea063318f7588908a185` of `YosysHQ/abc`). Its version is the version of
#   the package.
{
  lib,
  runCommand,
  b3sum,
  sc-slang-worker,
  sc-ghdl-worker,
  yosys,
}:
let
  slangVersion = lib.trim (builtins.readFile ../workers/slang/VERSION);
  slangBin = "${sc-slang-worker}/bin/sc-slang-worker";
  ghdlVersion = lib.trim (builtins.readFile ../workers/ghdl/VERSION);
  ghdlBin = "${sc-ghdl-worker}/bin/sc-ghdl-worker";
  abc = "${yosys}/bin/yosys-abc";
in
runCommand "sc-workers" { nativeBuildInputs = [ b3sum ]; } ''
  mkdir -p $out
  slang_digest=$(b3sum --no-names ${slangBin})
  ghdl_digest=$(b3sum --no-names ${ghdlBin})
  abc_digest=$(b3sum --no-names ${abc})
  printf '{"format":1,"workers":{"abc":{"path":"%s","version":"%s","blake3":"%s"},"ghdl":{"path":"%s","version":"%s","blake3":"%s"},"slang":{"path":"%s","version":"%s","blake3":"%s"}}}\n' \
    ${abc} "yosys-${yosys.version}" "$abc_digest" \
    ${ghdlBin} "${ghdlVersion}" "$ghdl_digest" \
    ${slangBin} "${slangVersion}" "$slang_digest" > $out/workers.json
''
