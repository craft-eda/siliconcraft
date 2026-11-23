# ABC of berkeley-abc, the ABC of `cargo xtask oracle logic`. Commit
# bd23a971519f70b1a8dbb8d0a2c0574eeb69af69 of `berkeley-abc/abc` (master of 2026-11-22). It is
# not the ABC that Yosys carries: the reference flow of `bench synth-compare`, ORFS and the
# `abc` worker use the copy of their Yosys pin. (University of California licence, `copyright.txt`;
# the notice is in `THIRD_PARTY.md`.) Run as a separate process, never linked.
{
  lib,
  stdenv,
  fetchFromGitHub,
  readline,
  cmake,
}:
stdenv.mkDerivation {
  pname = "abc";
  version = "bd23a97151";

  src = fetchFromGitHub {
    owner = "berkeley-abc";
    repo = "abc";
    rev = "bd23a971519f70b1a8dbb8d0a2c0574eeb69af69";
    hash = "sha256-BIJJKA/1ytX4He6KqSNoMxzDaXGspwfaZm+REL+j/p0=";
  };

  nativeBuildInputs = [ cmake ];
  buildInputs = [ readline ];

  # No download of googletest during the build.
  cmakeFlags = [ (lib.cmakeBool "ABC_SKIP_TESTS" true) ];

  installPhase = ''
    runHook preInstall
    install -Dm755 abc $out/bin/abc
    runHook postInstall
  '';

  meta = {
    description = "System for sequential logic synthesis and formal verification";
    homepage = "https://github.com/berkeley-abc/abc";
    license = lib.licenses.mit-modern;
    mainProgram = "abc";
    platforms = [ "x86_64-linux" ];
  };
}
