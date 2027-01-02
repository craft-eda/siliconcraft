# Lean 4.38.0-rc2 with Lake, the version that the Lean library of Aeneas and its Mathlib are built
# with (`crates/craft-lrat/lean/lean-toolchain`); nixpkgs has another one. The release of
# leanprover/lean4 (Apache-2.0), unpacked. Linux on x86-64 only.
{
  lib,
  stdenv,
  fetchurl,
  autoPatchelfHook,
  zstd,
}:
stdenv.mkDerivation rec {
  pname = "lean-aeneas";
  version = "4.38.0-rc2";

  src = fetchurl {
    url = "https://github.com/leanprover/lean4/releases/download/v${version}/lean-${version}-linux.tar.zst";
    hash = "sha256-uBL72sxhIh9zKmH0UeWmejNOJxpjQnLU/KL1N6Lk+Eo=";
  };

  nativeBuildInputs = [
    autoPatchelfHook
    zstd
  ];
  buildInputs = [ stdenv.cc.cc.lib ];

  dontConfigure = true;
  dontBuild = true;
  dontStrip = true;
  installPhase = ''
    runHook preInstall
    mkdir -p $out
    cp -r . $out
    runHook postInstall
  '';

  doInstallCheck = true;
  installCheckPhase = ''
    runHook preInstallCheck
    $out/bin/lean --version | grep -F "version ${version}"
    runHook postInstallCheck
  '';

  meta = {
    description = "The Lean toolchain of the proof of craft-lrat";
    homepage = "https://lean-lang.org";
    license = lib.licenses.asl20;
    platforms = [ "x86_64-linux" ];
  };
}
