# The Tracy command-line tools `tracy-capture` and `tracy-csvexport`, version 0.14.1
# (protocol 82, the one of the `tracy-client-sys` 0.30.1 that `siliconcraft` is built with; the nixpkgs
# package is 0.13.1 and speaks another protocol). Upstream wolfpld/tracy tag v0.14.1 (BSD-3-Clause).
# Only the two headless targets are built: no GUI, no window system libraries. They are run as
# processes by `cargo xtask bench corpus profile`, never linked. The CMake dependencies that
# upstream fetches at configure time come from nixpkgs (zstd, nlohmann_json, onetbb) or from the
# pinned sources below (capstone 6, which nixpkgs does not have, PPQSort and its helper), so the
# build needs no network.
{
  lib,
  stdenv,
  fetchFromGitHub,
  cmake,
  ninja,
  pkg-config,
  zstd,
  nlohmann_json,
  onetbb,
}:
let
  capstoneSrc = fetchFromGitHub {
    owner = "capstone-engine";
    repo = "capstone";
    rev = "6.0.0-Alpha10";
    hash = "sha256-b+QPfS/EhTulAZSvBNw5LTcnM2Wo/Fk8xXYxoeu6S80=";
  };
  ppqsort = fetchFromGitHub {
    owner = "GabTux";
    repo = "PPQSort";
    rev = "v1.0.6";
    hash = "sha256-HgM+p2QGd9C8A8l/VaEB+cLFDrY2HU6mmXyTNh7xd0A=";
  };
  packageProject = fetchFromGitHub {
    owner = "TheLartians";
    repo = "PackageProject.cmake";
    rev = "v1.11.1";
    hash = "sha256-E7WZSYDlss5bidbiWL1uX41Oh6JxBRtfhYsFU19kzIw=";
  };
in
stdenv.mkDerivation {
  pname = "tracy-tools";
  version = "0.14.1";

  src = fetchFromGitHub {
    owner = "wolfpld";
    repo = "tracy";
    rev = "v0.14.1";
    hash = "sha256-vcLI9jb7eYcR162LgBQ2P4A0oiZuYRfYRQiDhlAk5TI=";
  };

  nativeBuildInputs = [
    cmake
    ninja
    pkg-config
  ];
  buildInputs = [
    zstd
    nlohmann_json
    onetbb
  ];

  dontUseCmakeConfigure = true;
  env.NIX_CFLAGS_COMPILE = "-ltbb";

  # One configure per tool, each with its own copy of PPQSort and capstone: CPM patches the
  # source it is given, and a second patch of the same directory fails.
  buildPhase = ''
    runHook preBuild
    for tool in capture csvexport; do
      cp -R ${ppqsort} ppqsort-$tool
      cp -R ${capstoneSrc} capstone-$tool
      chmod -R u+w ppqsort-$tool capstone-$tool
      cp cmake/CPM.cmake ppqsort-$tool/cmake/CPM.cmake
      cmake -G Ninja -B $tool/build -S $tool \
        -DCMAKE_BUILD_TYPE=Release \
        -DDOWNLOAD_CAPSTONE=ON -DTRACY_STATIC=OFF \
        -DCPM_LOCAL_PACKAGES_ONLY=ON \
        -DCMAKE_MODULE_PATH=${./tracy-tools} \
        -DCPM_capstone_SOURCE=$PWD/capstone-$tool \
        -DCPM_PPQSort_SOURCE=$PWD/ppqsort-$tool \
        -DCPM_PackageProject.cmake_SOURCE=${packageProject}
      ninja -C $tool/build
    done
    runHook postBuild
  '';

  installPhase = ''
    runHook preInstall
    install -D -m 0555 capture/build/tracy-capture -t $out/bin
    install -D -m 0555 csvexport/build/tracy-csvexport -t $out/bin
    runHook postInstall
  '';

  meta = {
    description = "Tracy 0.14.1 headless capture and CSV export tools";
    homepage = "https://github.com/wolfpld/tracy";
    license = lib.licenses.bsd3;
    platforms = lib.platforms.linux;
  };
}
