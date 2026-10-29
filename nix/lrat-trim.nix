# lrat-trim, the LRAT proof checker and trimmer that certifaiger runs on the proofs of CaDiCaL.
# Version 0.2.1-rc2, commit b30f400f4ee5c32b77ee566a7c006081b521534f of arminbiere/lrat-trim
# (MIT, `LICENSE`). Not in nixpkgs. A single C file, built as the upstream makefile does it.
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
    rev = "b30f400f4ee5c32b77ee566a7c006081b521534f";
    hash = "sha256-qdg9fDvuyv3oOu9tmFQhh2tu40LeBnktLg3ALtxg04Q=";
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

  meta = {
    description = "LRAT proof checker and trimmer";
    homepage = "https://github.com/arminbiere/lrat-trim";
    license = lib.licenses.mit;
    mainProgram = "lrat-trim";
    platforms = [ "x86_64-linux" ];
  };
}
