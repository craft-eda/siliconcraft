# lrat-trim, the LRAT proof checker and trimmer that certifaiger runs on the proofs of CaDiCaL.
# Commit adba6e61368e91957c79bf952b29800f05dbee51 of arminbiere/lrat-trim, `git describe`
# `rel-0.2.1-rc2-9-gadba6e6` (release 0.2.1-rc2 plus 9 commits; the revision the trial ran).
# The binary prints `0.2.1-rc2` for `--version`, which is the version used everywhere (the
# manifest too); the install check keeps the two equal. (MIT, `LICENSE`). Not in nixpkgs. A single C file, built as the upstream makefile does it.
# Run as a separate process by certifaiger, never linked.
{
  lib,
  stdenv,
  fetchFromGitHub,
}:
stdenv.mkDerivation {
  pname = "lrat-trim";
  version = "0.2.1-rc2";

  src = fetchFromGitHub {
    owner = "arminbiere";
    repo = "lrat-trim";
    rev = "adba6e61368e91957c79bf952b29800f05dbee51";
    hash = "sha256-aXgUaUfFgehVXF2Sv4kEzhxurkMxnU92miFYPBDnL6w=";
  };

  dontConfigure = true;
  buildPhase = ''
    runHook preBuild
    $CC -O2 -o lrat-trim lrat-trim.c
    runHook postBuild
  '';
  installPhase = ''
    runHook preInstall
    install -Dm755 lrat-trim $out/bin/lrat-trim
    runHook postInstall
  '';

  doInstallCheck = true;
  installCheckPhase = ''
    runHook preInstallCheck
    test "$($out/bin/lrat-trim --version)" = "0.2.1-rc2"
    runHook postInstallCheck
  '';

  meta = {
    description = "LRAT proof checker and trimmer";
    homepage = "https://github.com/arminbiere/lrat-trim";
    license = lib.licenses.mit;
    mainProgram = "lrat-trim";
    platforms = [ "x86_64-linux" ];
  };
}
