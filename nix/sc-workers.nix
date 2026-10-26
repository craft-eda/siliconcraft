# The worker manifest `workers.json` (format 1) that `sc_worker::Workers::from_manifest`
# reads: the path, version and blake3 digest of each pinned worker. `SC_WORKERS` points at it.
{
  lib,
  runCommand,
  b3sum,
  sc-slang-worker,
}:
let
  version = lib.trim (builtins.readFile ../workers/slang/VERSION);
  bin = "${sc-slang-worker}/bin/sc-slang-worker";
in
runCommand "sc-workers" { nativeBuildInputs = [ b3sum ]; } ''
  mkdir -p $out
  digest=$(b3sum --no-names ${bin})
  printf '{"format":1,"workers":{"slang":{"path":"%s","version":"%s","blake3":"%s"}}}\n' \
    ${bin} "${version}" "$digest" > $out/workers.json
''
