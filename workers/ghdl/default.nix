# The GHDL worker: one binary (Ada bridge + C++20 driver) that elaborates a VHDL request bundle
# against libghdl and writes a canonical exchange (`sc-slang-exchange` version 1).
# `VERSION` is compiled in and is the worker version field of every exchange.
{
  lib,
  stdenv,
  gnat,
  ghdl-mcode,
}:
let
  version = lib.trim (builtins.readFile ./VERSION);
  ghdlSrc = ghdl-mcode.src;
in
stdenv.mkDerivation {
  pname = "sc-ghdl-worker";
  version = version;
  # The root is `workers/`, so the build sees the sandbox it shares with the slang worker.
  src = lib.fileset.toSource {
    root = ./..;
    fileset = lib.fileset.unions [
      ./src
      ../sandbox
    ];
  };
  sourceRoot = "source/ghdl/src";
  nativeBuildInputs = [ gnat ];
  buildInputs = [ ghdl-mcode ];
  dontConfigure = true;
  buildPhase = ''
    runHook preBuild
    adaFlags=(
      -O2 -gnat12 -gnatwa
      -I.
      -I${ghdlSrc}/src
      -I${ghdlSrc}/src/vhdl
      -I${ghdlSrc}/src/vhdl/libghdl
      -I${ghdlSrc}/src/synth
      -I${ghdlSrc}/src/grt
      -I${ghdlSrc}/src/psl
      -I${ghdlSrc}/src/ghdldrv
      -I${ghdlSrc}/src/verilog
    )
    for f in *.ads; do
      if [ ! -f "''${f%.ads}.adb" ]; then
        ${gnat}/bin/gcc -c "''${adaFlags[@]}" "$f" -o "''${f%.ads}.o"
      fi
    done
    for f in *.adb; do
      ${gnat}/bin/gcc -c "''${adaFlags[@]}" "$f" -o "''${f%.adb}.o"
    done
    cxxFlags=(
      -std=c++20 -O2 -Wall -Wextra
      -I../../sandbox
      "-DSC_WORKER_VERSION=\"${version}\""
      "-DSC_GHDL_PREFIX=\"${ghdl-mcode}\""
    )
    for f in *.cpp; do
      $CXX "''${cxxFlags[@]}" -c "$f" -o "''${f%.cpp}.o"
    done
    $CXX "''${cxxFlags[@]}" -c ../../sandbox/sandbox.cpp -o sandbox.o
    adaLibDir=$(dirname $(${gnat}/bin/gcc -print-file-name=adalib/libgnat.so))
    $CXX *.o \
      -L${ghdl-mcode}/lib -Wl,-rpath,${ghdl-mcode}/lib \
      -L"$adaLibDir" -Wl,-rpath,"$adaLibDir" \
      -lghdl-6_0_0 -lgnat -lpthread \
      -o sc-ghdl-worker
    runHook postBuild
  '';
  installPhase = ''
    runHook preInstall
    install -D sc-ghdl-worker $out/bin/sc-ghdl-worker
    runHook postInstall
  '';
  meta.mainProgram = "sc-ghdl-worker";
}
