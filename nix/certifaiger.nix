# certifaiger, the independent checker of safety certificates for AIGER models, with the
# tools its `check` script runs.
#
# Version 10.4.0, commit ba86b456c32464929c9457450922cd88b4216afc of Froleyks/certifaiger
# (MIT, `LICENSE`; Copyright Nils Froleyks and Emily Yu). Not in nixpkgs. Its CMake build
# downloads aiger, CaDiCaL, lrat-trim and runlim at build time. Here every download is
# replaced by a pinned nix input: the `deps/*/*_bin.cmake` files are emptied, the aiger
# library comes from `FETCHCONTENT_SOURCE_DIR_AIGER`, and `bin/` holds symbolic links to
# the tools, so the unmodified `check` script finds them (it looks next to itself).
#
# - CaDiCaL 3.0.1 from nixpkgs, run with `--lrat`.
# - lrat-trim (`lrat-trim.nix`), the LRAT proof checker.
# - aiger `development`, commit 039ec1a2cc37d3093ac35c4b6df65336b346f409 (MIT). nixpkgs has
#   1.9.20, whose `aigsplit` has no `-n` flag, and the library certifaiger links is in the
#   `certifaiger-cmake` directory of this commit only.
# - runlim, commit 188f1e07fa233b787589900e0184092b49167706 of arminbiere/runlim (MIT).
#
# The build is `-DSAT=cadical -DPROOF=lrat-trim -DSTATIC=OFF -DCHECK=ON`. The install check
# runs the scripts on the files under `certifaiger-test/`: an accepted pair, a forged
# witness that is rejected, and a pair without latches that is accepted.
{
  lib,
  stdenv,
  fetchFromGitHub,
  cmake,
  makeWrapper,
  coreutils,
  bash,
  gnused,
  cadical,
  lrat-trim,
}:
let
  aigerSrc = fetchFromGitHub {
    owner = "arminbiere";
    repo = "aiger";
    rev = "039ec1a2cc37d3093ac35c4b6df65336b346f409";
    hash = "sha256-evW5QSdXnT5rgxCRBYnvrE2zUAu/ZuH4Y2jHznXNAn4=";
  };
  runlimSrc = fetchFromGitHub {
    owner = "arminbiere";
    repo = "runlim";
    rev = "188f1e07fa233b787589900e0184092b49167706";
    hash = "sha256-k5ZQdm8zpi5hw8G/rDQzU8J3CgbyUnvzMPckbNZrlaQ=";
  };
  aigerTools = [
    "aigtocnf"
    "aigsim"
    "aigfuzz"
    "aigdd"
    "aigtoaig"
    "aigor"
    "aigsplit"
    "aigunfair"
  ];
  tools = stdenv.mkDerivation {
    pname = "certifaiger-tools";
    version = "aiger-039ec1a2-runlim-188f1e07";
    dontUnpack = true;
    dontConfigure = true;
    buildPhase = ''
      cp -r ${aigerSrc} aiger
      cp -r ${runlimSrc} runlim
      chmod -R u+w aiger runlim
      patchShebangs aiger runlim
      (cd aiger && ./configure.sh && make ${lib.concatStringsSep " " aigerTools})
      (cd runlim && ./configure.sh && make runlim)
    '';
    installPhase = ''
      mkdir -p $out/bin
      for t in ${lib.concatStringsSep " " aigerTools}; do install -m755 aiger/$t $out/bin/$t; done
      install -m755 runlim/runlim $out/bin/runlim
    '';
  };
in
stdenv.mkDerivation {
  pname = "certifaiger";
  version = "10.4.0";

  src = fetchFromGitHub {
    owner = "Froleyks";
    repo = "certifaiger";
    rev = "ba86b456c32464929c9457450922cd88b4216afc";
    hash = "sha256-KkpLGdcZmxSgva2aFtiGCGugey5NPLNLJZtf7YexQcw=";
  };

  nativeBuildInputs = [
    cmake
    makeWrapper
  ];

  # The download rules of the four tools; the tools come from nix.
  postPatch = ''
    for f in deps/aiger/aiger_bin.cmake deps/cadical/cadical_bin.cmake \
             deps/lrat-trim/lrat-trim_bin.cmake deps/runlim/runlim_bin.cmake; do
      echo "# provided by nix" > $f
    done
    cp -r ${aigerSrc} $NIX_BUILD_TOP/aiger-src
    chmod -R u+w $NIX_BUILD_TOP/aiger-src
  '';

  preConfigure = ''
    cmakeFlagsArray+=(-DFETCHCONTENT_SOURCE_DIR_AIGER=$NIX_BUILD_TOP/aiger-src)
  '';
  cmakeFlags = [
    "-DSAT=cadical"
    "-DPROOF=lrat-trim"
    "-DSTATIC=OFF"
    "-DCHECK=ON"
    "-DFETCHCONTENT_FULLY_DISCONNECTED=ON"
  ];

  postInstall = ''
    for t in ${lib.concatStringsSep " " aigerTools} runlim; do
      ln -s ${tools}/bin/$t $out/bin/$t
    done
    ln -s ${cadical}/bin/cadical $out/bin/cadical
    ln -s ${lrat-trim}/bin/lrat-trim $out/bin/lrat-trim
    # The scripts call coreutils, sed and bash through PATH: put the pinned ones first, so
    # a caller with an empty environment can run them. The wrapper keeps `$0` and the
    # script stays next to its tools.
    for s in check check_sat check_unsat limit; do
      wrapProgram $out/bin/$s --inherit-argv0 \
        --prefix PATH : ${lib.makeBinPath [ coreutils bash gnused ]}
    done
  '';

  doInstallCheck = true;
  installCheckPhase = ''
    runHook preInstallCheck
    t=${./certifaiger-test}
    export TMPDIR=$(mktemp -d)
    $out/bin/check $t/model.aag $t/witness.aag
    # The forged witness fails the safety check itself, not any other step.
    if $out/bin/check $t/model.aag $t/forged.aag > forged.log 2>&1; then
      echo "the forged witness was accepted" >&2
      exit 1
    fi
    grep -q "Safety check failed" forged.log || { cat forged.log >&2; exit 1; }
    # An empty environment (PATH unset) is enough.
    env -i TMPDIR=$TMPDIR $out/bin/check $t/model.aag $t/witness.aag
    $out/bin/check $t/comb-model.aag $t/comb-witness.aag
    runHook postInstallCheck
  '';

  meta = {
    description = "Independent checker of safety certificates for AIGER models";
    homepage = "https://github.com/Froleyks/certifaiger";
    license = lib.licenses.mit;
    mainProgram = "check";
    platforms = [ "x86_64-linux" ];
  };
}
