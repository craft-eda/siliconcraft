# mbx (mr boxington), the Cargo build cache of the dev shells: it restores matching compiler
# outputs from a store on a local disk and compiles the rest. Version 2.2.0 of jdx/mr-boxington,
# MIT. It is not in nixpkgs at our pin, so this takes the release archive of the project (a
# static binary on Linux) with the SHA-256 of its `SHA256SUMS`. It runs as a separate process and
# never enters the dependency graph of our crates.
#
# `bin/mbx` is the tool. `libexec/mbx/cargo` is its Cargo shim (the script `mbx setup` writes):
# a `cargo` that runs mbx in shim mode, which runs the next `cargo` on `PATH` with its compiler
# shims. The dev shells put that folder first on `PATH` unless they build through sccache
# (`SILICONCRAFT_BUILD_CACHE`, `flake.nix`); the design page `build-cache` says why.
{ lib, stdenv, fetchurl, runCommand, runtimeShell }:

let
  version = "2.2.0";
  archives = {
    x86_64-linux = {
      triple = "x86_64-unknown-linux-musl";
      sha256 = "da6408db1e6f546a7193efc2f9400912d801790c9e9a36ec269bdc39a053e1cc";
    };
    aarch64-linux = {
      triple = "aarch64-unknown-linux-musl";
      sha256 = "e333266aef198510fd0547ad9237b6bd3895337c7d1208e0b5aa16817e057464";
    };
    aarch64-darwin = {
      triple = "aarch64-apple-darwin";
      sha256 = "98e1015f18f6b90c27365f0721f6ded9af5def1dbe5cb07ee2c1f253002eef72";
    };
  };
  archive = archives.${stdenv.hostPlatform.system};
  src = fetchurl {
    url = "https://github.com/jdx/mr-boxington/releases/download/v${version}/mbx-${archive.triple}.tar.gz";
    inherit (archive) sha256;
  };
in
runCommand "mbx-${version}" {
  meta = {
    description = "Cargo build cache that restores matching compiler outputs from a shared store";
    homepage = "https://github.com/jdx/mr-boxington";
    license = lib.licenses.mit;
    sourceProvenance = [ lib.sourceTypes.binaryNativeCode ];
    platforms = builtins.attrNames archives;
    mainProgram = "mbx";
  };
} ''
  mkdir -p $out/bin $out/libexec/mbx $out/share/doc/mbx
  tar -xzf ${src} -C $out/share/doc/mbx LICENSE NOTICE
  tar -xzf ${src} -C $out/bin mbx
  chmod 755 $out/bin/mbx
  cat > $out/libexec/mbx/cargo <<EOF
  #!${runtimeShell}
  MBX_CARGO_SHIM_MODE=1
  MBX_CARGO_SHIM_PATH=$out/libexec/mbx/cargo
  export MBX_CARGO_SHIM_MODE MBX_CARGO_SHIM_PATH
  exec $out/bin/mbx "\$@"
  EOF
  chmod 755 $out/libexec/mbx/cargo
''
