# The driver of `cargo xtask oracle logic` for mockturtle: reads an AIGER file, runs one named
# pass (see driver.cpp), writes an AIGER file and prints one line of JSON. The library is header
# only and is compiled into the program from the pinned source; the program is a process run by
# the oracle, never linked into or shipped with the tool.
{
  stdenv,
  mockturtle-src,
}:
stdenv.mkDerivation {
  pname = "mockturtle-driver";
  version = "0-unstable";
  src = mockturtle-src;
  dontConfigure = true;
  buildPhase = ''
    runHook preBuild
    $CXX -std=c++17 -O2 -DFMT_HEADER_ONLY=1 \
      -Iinclude \
      -isystem lib/fmt -isystem lib/kitty -isystem lib/lorina -isystem lib/rang \
      -isystem lib/parallel_hashmap -isystem lib/json -isystem lib/abcesop \
      -isystem lib/bill -isystem lib/percy -isystem lib/abcsat -DDISABLE_NAUTY -DABC_NAMESPACE=pabc \
      -DLIN64 -DABC_NO_USE_READLINE \
      ${./driver.cpp} lib/abcesop/*.cpp -w -o mockturtle-driver
    runHook postBuild
  '';
  installPhase = ''
    runHook preInstall
    mkdir -p $out/bin
    cp mockturtle-driver $out/bin/
    runHook postInstall
  '';
}
