{
  description = "SiliconCraft development shell";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs =
    { self, nixpkgs, ... }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
        "aarch64-darwin"
      ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
    in
    {
      packages = forAllSystems (pkgs: {
        sky130-hd = pkgs.callPackage ./nix/sky130.nix { };
        limbo-src = pkgs.callPackage ./nix/limbo-src.nix { };
        limbo-bookshelf-dump = pkgs.callPackage ./nix/limbo-bookshelf-dump {
          limbo-src = self.packages.${pkgs.stdenv.hostPlatform.system}.limbo-src;
        };
        ispd2005 = pkgs.callPackage ./nix/ispd2005.nix { };
      });

      devShells = forAllSystems (pkgs: rec {
        default = pkgs.mkShell {
          packages = with pkgs; [
            rustc
            cargo
            rustfmt
            clippy
            rust-analyzer
            cargo-nextest
            cargo-deny
            cargo-fuzz
            cargo-machete
            sccache
            mold
            gh
            taplo
            nodejs_24
            pnpm
          ];
          # The sky130_fd_sc_hd Liberty file, tech LEF and per-cell LEF files.
          SC_SKY130_HD = self.packages.${pkgs.stdenv.hostPlatform.system}.sky130-hd;
          # Every build goes through sccache; the cache directory and size come
          # from the environment (CI sets them in the runner unit).
          RUSTC_WRAPPER = "sccache";
          CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS = "-C link-arg=-fuse-ld=mold";
          CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUSTFLAGS = "-C link-arg=-fuse-ld=mold";
        };
        # The default shell plus the ISPD 2005 benchmarks (large downloads).
        bench = pkgs.mkShell {
          inputsFrom = [ default ];
          SC_ISPD2005 = self.packages.${pkgs.stdenv.hostPlatform.system}.ispd2005;
        };
      });
    };
}
