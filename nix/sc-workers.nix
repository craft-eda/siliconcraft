# The worker manifest `workers.json` (format 1) that `craft_worker::Workers::from_manifest`
# reads: the path, version and blake3 digest of each pinned worker. `SC_WORKERS` points at it.
#
# - `slang`: the slang worker of this repository.
# - `ghdl`: the GHDL worker of this repository, where nixpkgs builds GHDL. Elsewhere (macOS) the
#   flake passes null and the manifest has no `ghdl` entry.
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
  abc = "${yosys}/bin/yosys-abc";
  # One `"<name>":{...},` entry; the entries are written in the order of their names.
  entry = name: path: version: ''
    printf '"%s":{"path":"%s","version":"%s","blake3":"%s"},' \
      ${name} ${path} "${version}" "$(b3sum --no-names ${path})"
  '';
in
runCommand "sc-workers" { nativeBuildInputs = [ b3sum ]; } ''
  mkdir -p $out
  {
    printf '{"format":1,"workers":{'
    ${entry "abc" abc "yosys-${yosys.version}"}
    ${lib.optionalString (sc-ghdl-worker != null)
      (entry "ghdl" "${sc-ghdl-worker}/bin/sc-ghdl-worker" ghdlVersion)}
    printf '"slang":{"path":"%s","version":"%s","blake3":"%s"}}}\n' \
      ${slangBin} "${slangVersion}" "$(b3sum --no-names ${slangBin})"
  } > $out/workers.json
''
