# The tool manifest `equiv-tools.json` (format 1) of the equivalence check: the path, version
# and blake3 digest of the pinned tools it runs as processes. `SC_EQUIV_TOOLS` points at it.
#
# - `slang`: `bin/slang` of the `slang` package, and the package root `root`, whose headers and
#   library the inventory of slang kinds reads, and its source `src`, whose `scripts/systemnames.txt`
#   lists the system subroutine names.
# - `certifaiger`: `bin/check` of the `certifaiger` package, with the versions of the SAT
#   solver and the proof checker it runs.
# - `ric3`: `bin/ric3` of the `ric3` package (`nix/ric3.nix`), with the commit it is built from.
{
  runCommand,
  b3sum,
  slang,
  certifaiger,
  cadical,
  lrat-trim,
  ric3,
}:
let
  slangBin = "${slang}/bin/slang";
  checkBin = "${certifaiger}/bin/check";
  ric3Bin = "${ric3}/bin/ric3";
in
runCommand "equiv-tools" { nativeBuildInputs = [ b3sum ]; } ''
  mkdir -p $out
  # The labels of the manifest are the versions the binaries print.
  test "$(${lrat-trim}/bin/lrat-trim --version)" = "${lrat-trim.version}"
  test "$(${cadical}/bin/cadical --version)" = "${cadical.version}"
  test "$(${ric3Bin} --version)" = "rIC3 ${ric3.version}"
  slang_digest=$(b3sum --no-names ${slangBin})
  check_digest=$(b3sum --no-names ${checkBin})
  ric3_digest=$(b3sum --no-names ${ric3Bin})
  printf '{"format":1,"tools":{"certifaiger":{"path":"%s","version":"%s","blake3":"%s","cadical":"%s","lrat_trim":"%s"},"ric3":{"path":"%s","version":"%s","blake3":"%s","rev":"%s"},"slang":{"path":"%s","root":"%s","src":"%s","version":"%s","blake3":"%s"}}}\n' \
    ${checkBin} "${certifaiger.version}" "$check_digest" "${cadical.version}" "${lrat-trim.version}" \
    ${ric3Bin} "${ric3.version}" "$ric3_digest" "${ric3.src.rev}" \
    ${slangBin} "${slang}" "${slang.src}" "${slang.version}" "$slang_digest" > $out/equiv-tools.json
''
