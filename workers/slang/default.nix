# The slang worker: one C++20 binary that elaborates a request bundle and writes an exchange.
# `VERSION` is compiled in and is the `slang` field of every exchange. Build flags follow the
# compile definitions that the slang package exports (`slangTargets.cmake`).
{
  lib,
  stdenv,
  slang,
  fmt,
  boost,
  mimalloc,
  tomlplusplus,
}:
let
  version = lib.trim (builtins.readFile ./VERSION);
in
stdenv.mkDerivation {
  pname = "sc-slang-worker";
  version = version;
  src = ./src;
  buildInputs = [
    slang
    fmt
    boost
    mimalloc
    tomlplusplus
  ];
  dontConfigure = true;
  buildPhase = ''
    runHook preBuild
    flags=(
      -std=c++20 -O2 -Wall -Wextra
      "-DSC_WORKER_VERSION=\"${version}\""
      -DSLANG_USE_SYSTEM_BOOST -DSLANG_USE_THREADS -DSLANG_STATIC_DEFINE
      -I${slang}/include
    )
    for f in *.cpp; do
      $CXX "''${flags[@]}" -c "$f" -o "''${f%.cpp}.o"
    done
    # The `--ast-json` mode is `astjson.o`. It must reference no symbol of the worker (namespace
    # `sc`): not the emitter, not the exchange writer, not the request reader. It can only reach
    # slang. The build fails when it does.
    if nm -C --undefined-only astjson.o | grep -E ' sc::'; then
      echo "astjson.o references the symbols of the worker listed above" >&2
      exit 1
    fi
    $CXX *.o ${slang}/lib/libsvlang.a \
      -lfmt -lmimalloc -ltomlplusplus -lpthread \
      -o sc-slang-worker
    runHook postBuild
  '';
  installPhase = ''
    runHook preInstall
    install -D sc-slang-worker $out/bin/sc-slang-worker
    runHook postInstall
  '';
  meta.mainProgram = "sc-slang-worker";
}
