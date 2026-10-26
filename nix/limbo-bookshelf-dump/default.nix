# Dumps what Limbo's Bookshelf parser reads (see dump.cpp). The parser library comes from
# Limbo's own CMake build at the pinned commit; only the Bookshelf parser and its zlib
# stream helper are compiled. Used by `cargo xtask oracle bookshelf`; never linked into
# or shipped with the tool.
{
  stdenv,
  cmake,
  flex,
  bison,
  zlib,
  boost,
  limbo-src,
}:
stdenv.mkDerivation {
  pname = "limbo-bookshelf-dump";
  version = "0-unstable";
  src = limbo-src;
  nativeBuildInputs = [
    cmake
    flex
    bison
  ];
  buildInputs = [
    zlib
    # Not used by the Bookshelf parser: Limbo's top-level CMake requires Boost at configure time.
    boost
  ];
  cmakeFlags = [
    "-DCMAKE_BUILD_TYPE=Release"
    "-DCMAKE_POLICY_VERSION_MINIMUM=3.5"
    "-DCMAKE_POLICY_DEFAULT_CMP0167=OLD"
    "-DCMAKE_CXX_ABI=1"
    "-DALGORITHMS=OFF"
    "-DGEOMETRY=OFF"
    "-DPROGRAMOPTIONS=OFF"
    "-DSOLVERS=OFF"
    "-DGENERATE_DOCS=OFF"
    "-DINSTALL_LIMBO=OFF"
    "-DENABLE_TEST=OFF"
    "-DPARSER_DEF=OFF"
    "-DPARSER_EBEAM=OFF"
    "-DPARSER_GDF=OFF"
    "-DPARSER_GDSII=OFF"
    "-DPARSER_LEF=OFF"
    "-DPARSER_LP=OFF"
    "-DPARSER_VERILOG=OFF"
  ];
  # Only the parser and its zlib stream helper; the rest of Limbo is not needed.
  buildFlags = [
    "bookshelfparser"
    "gzstream"
  ];
  dontInstall = true;
  postBuild = ''
    mkdir -p $out/bin
    parser=$(find . -name libbookshelfparser.a | head -n1)
    gz=$(find . -name libgzstream.a | head -n1)
    $CXX -std=c++14 -O2 -D_GLIBCXX_USE_CXX11_ABI=1 -DZLIB=1 \
      -I$NIX_BUILD_TOP/$sourceRoot -I$NIX_BUILD_TOP/$sourceRoot/limbo/parsers/bookshelf/bison \
      ${./dump.cpp} $parser $gz -lz -o $out/bin/limbo-bookshelf-dump
  '';
}
