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
        # The `siliconcraft` command line: `nix run github:craft-eda/siliconcraft -- --help`.
        siliconcraft = pkgs.callPackage ./nix/siliconcraft.nix { };
        default = self.packages.${pkgs.stdenv.hostPlatform.system}.siliconcraft;
        sky130-hd = pkgs.callPackage ./nix/sky130.nix { };
        # The ASAP7 RVT TT standard cells: Liberty, cell LEF and tech LEF.
        asap7 = pkgs.callPackage ./nix/asap7.nix { };
        asap7-ccs = pkgs.callPackage ./nix/asap7-ccs.nix { };
        # The ASAP7 platform files of the ISPD 2026 contest: L, R and SL cells and the tech LEF.
        asap7-ispd26 = pkgs.callPackage ./nix/asap7-ispd26.nix { };
        sky130-sram = pkgs.callPackage ./nix/sky130-sram.nix { };
        # The sky130 I/O cells (`sky130_ef_io` of open_pdks) and the IHP sg13g2 I/O cells.
        sky130-io = pkgs.callPackage ./nix/sky130-io.nix { };
        ihp-io = pkgs.callPackage ./nix/ihp-io.nix { };
        icsprout55 = pkgs.callPackage ./nix/icsprout55.nix { };
        icsprout55-sram = pkgs.callPackage ./nix/icsprout55-sram.nix { };
        # The interconnect model files of open kits.
        open-tech = pkgs.callPackage ./nix/open-tech.nix { };
        # The OpenROAD pad test `skywater130_coyote_tc` (script, golden DEF, netlist, I/O LEF
        # files) at the pinned OpenROAD commit: the gate of the I/O ring.
        openroad-pad-test = pkgs.callPackage ./nix/openroad-pad-test.nix { };
        limbo-src = pkgs.callPackage ./nix/limbo-src.nix { };
        limbo-bookshelf-dump = pkgs.callPackage ./nix/limbo-bookshelf-dump {
          limbo-src = self.packages.${pkgs.stdenv.hostPlatform.system}.limbo-src;
        };
        # mockturtle and the driver `cargo xtask oracle logic` runs as a process (never linked).
        mockturtle-src = pkgs.callPackage ./nix/mockturtle-src.nix { };
        mockturtle-driver = pkgs.callPackage ./nix/mockturtle-driver {
          mockturtle-src = self.packages.${pkgs.stdenv.hostPlatform.system}.mockturtle-src;
        };
        ispd2005 = pkgs.callPackage ./nix/ispd2005.nix { };
        # The public ISPD 2026 buffering and sizing benchmarks we read (aes and jpeg).
        ispd26 = pkgs.callPackage ./nix/ispd26.nix { };
        # The headless Tracy 0.14.1 tools (`tracy-capture`, `tracy-csvexport`) that
        # `cargo xtask bench corpus profile` runs; the version of the Tracy client of `siliconcraft`.
        tracy-tools = pkgs.callPackage ./nix/tracy-tools.nix { };
        # The ISPD 2005 contest scripts (hpwl.pl, legal2.pl); run only by `cargo xtask`.
        ispd2005-scripts = pkgs.callPackage ./nix/ispd2005-scripts.nix { };
        # The ISPD 2008 global routing benchmarks and the contest evaluation script.
        ispd2008 = pkgs.callPackage ./nix/ispd2008.nix { };
        ispd2008-eval = pkgs.callPackage ./nix/ispd2008-eval.nix { };
        # The RTL frontend corpus: Ibex, the EPFL suite and sv-tests (`bench/frontend`).
        ibex-src = pkgs.callPackage ./nix/ibex-src.nix { };
        epfl = pkgs.callPackage ./nix/epfl.nix { };
        # The clock domain crossing FIFO of the RTL frontend corpus (`bench/frontend/common-cells.toml`).
        common-cells-src = pkgs.callPackage ./nix/common-cells-src.nix { };
        sv-tests = pkgs.callPackage ./nix/sv-tests.nix { };
        # The rtl-bench suite, release package (`bench/corpus/rtl-bench.toml`).
        rtl-bench = pkgs.callPackage ./nix/rtl-bench.nix { };
        # External timing references (GPL-3.0 OpenSTA, BSD-3-Clause OpenROAD). Only the
        # `ref` shell uses them, as processes run by `cargo xtask bench`.
        opensta = pkgs.callPackage ./nix/opensta.nix { };
        openroad = pkgs.callPackage ./nix/openroad.nix { };
        # OpenROAD-flow-scripts, the reference flow `cargo xtask bench corpus pnr --flow orfs` runs with that
        # OpenROAD. Only the `ref` shell uses it.
        orfs = pkgs.callPackage ./nix/orfs.nix { };
        # The reference synthesis tool (ISC Yosys), also only a
        # process run by `cargo xtask bench`. Yosys 0.70 is the nixpkgs package; it has the
        # SystemVerilog frontend built in and its own copy of ABC.
        yosys = pkgs.yosys;
        # ABC of berkeley-abc at a fixed commit: the ABC of `cargo xtask oracle logic`. The reference
        # flow and the `abc` worker keep the ABC of the Yosys pin.
        abc = pkgs.callPackage ./nix/abc.nix { };
        # rIC3, the model checker that decides the sign-off equivalence (`cargo xtask bench sec`),
        # and the PDK functional model of the clock gate cell that the hand-written model is
        # checked against. Only the `ref` shell uses them.
        ric3 = pkgs.callPackage ./nix/ric3.nix { };
        # The Cargo build cache of the dev shells and its Cargo shim (`nix/mbx.nix`).
        mbx = pkgs.callPackage ./nix/mbx.nix { };
        sky130-models = pkgs.callPackage ./nix/sky130-models.nix { };
        # The transistor netlists and models of `cargo xtask bench spice`, with ngspice in the
        # `ref` shell.
        sky130-spice = pkgs.callPackage ./nix/sky130-spice.nix { };
        # The ASAP7 netlists, model card and BSIM-CMG (as an OSDI library) of `cargo xtask bench
        # timing-spice`. OpenVAF is a build input of this package only.
        asap7-spice = pkgs.callPackage ./nix/asap7-spice.nix { };
        # slang v12.1 and the worker that links it. Only the `synth` shell and the nightly
        # job use them; the default shell and CI never build slang.
        slang = pkgs.callPackage ./nix/slang.nix { };
        sc-slang-worker = pkgs.callPackage ./workers/slang { };
        # GHDL 6.0.0 worker (GPL-2.0+, separate process, never linked into Rust).
        sc-ghdl-worker = pkgs.callPackage ./workers/ghdl { };
        # The equivalence check tools, run as processes: certifaiger with CaDiCaL and lrat-trim
        # (checked certificates) and the manifest `SC_EQUIV_TOOLS` of them and the slang driver.
        lrat-trim = pkgs.callPackage ./nix/lrat-trim.nix { };
        certifaiger = pkgs.callPackage ./nix/certifaiger.nix {
          lrat-trim = self.packages.${pkgs.stdenv.hostPlatform.system}.lrat-trim;
        };
        equiv-tools = pkgs.callPackage ./nix/equiv-tools.nix {
          slang = self.packages.${pkgs.stdenv.hostPlatform.system}.slang;
          certifaiger = self.packages.${pkgs.stdenv.hostPlatform.system}.certifaiger;
          lrat-trim = self.packages.${pkgs.stdenv.hostPlatform.system}.lrat-trim;
        };
        # Aeneas with Charon, and the Lean of its library: they check the proof of `crates/craft-lrat`.
        aeneas = pkgs.callPackage ./nix/aeneas.nix { };
        lean-aeneas = pkgs.callPackage ./nix/lean-aeneas.nix { };
        # The manifest of the pinned workers: the slang worker, the GHDL worker and `yosys-abc`.
        sc-workers = pkgs.callPackage ./nix/sc-workers.nix {
          sc-slang-worker = self.packages.${pkgs.stdenv.hostPlatform.system}.sc-slang-worker;
          # GHDL has no build for macOS in nixpkgs: there the manifest has no `ghdl` entry.
          sc-ghdl-worker =
            if pkgs.lib.meta.availableOn pkgs.stdenv.hostPlatform pkgs.ghdl-mcode
            then self.packages.${pkgs.stdenv.hostPlatform.system}.sc-ghdl-worker
            else null;
          yosys = self.packages.${pkgs.stdenv.hostPlatform.system}.yosys;
        };
      });

      devShells = forAllSystems (pkgs:
        let
          nativeLibraries = with pkgs; lib.optionals stdenv.hostPlatform.isLinux [
            libxkbcommon wayland libGL vulkan-loader libX11 libXcursor libXi libXrandr
          ];
          # The rustc wrapper of the sccache builds. sccache cannot cache an incremental
          # compilation (the workspace crates in the dev profile), but it still queues it
          # through its one server, where builds of several worktrees waited minutes for a
          # slot. Such a call runs rustc directly; every other call (registry crates,
          # release builds) goes through sccache as before.
          rustcWrapper = pkgs.writeShellScript "sc-rustc-wrapper" ''
            for arg in "$@"; do
              case "$arg" in
                incremental=*|-Cincremental=*) exec "$@" ;;
              esac
            done
            exec ${pkgs.sccache}/bin/sccache "$@"
          '';
          mbx = self.packages.${pkgs.stdenv.hostPlatform.system}.mbx;
        in rec {
        default = pkgs.mkShell ({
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
            mbx
            # The tunnel of the batch jobs to a shared cache with a pinned certificate (`xtask/src/lsf_remote.sh`).
            stunnel
            mold
            gh
            git
            pkg-config
            taplo
            cargo-dist
            # The command line tool that binds the wasm bundle of `cargo xtask web` to the page; its
            # version must be the `wasm-bindgen` version of Cargo.lock (the task checks it).
            wasm-bindgen-cli
            # The linker of the wasm target (`wasm-ld`).
            lld
            vale
            nodejs_24
            pnpm
            # Lean 4 with Lake: the Word IR semantics library (`crates/craft-lean/lean`).
            lean4
          ] ++ nativeLibraries;
          # The C compiler and archiver of the wasm target (zstd-sys builds C for the browser page
          # of `cargo xtask web`); the wrapped compiler of the shell does not target wasm.
          CC_wasm32_unknown_unknown = "${pkgs.llvmPackages.clang-unwrapped}/bin/clang";
          AR_wasm32_unknown_unknown = "${pkgs.llvmPackages.bintools-unwrapped}/bin/llvm-ar";
          # The sky130_fd_sc_hd Liberty file, tech LEF and per-cell LEF files.
          SC_SKY130_HD = self.packages.${pkgs.stdenv.hostPlatform.system}.sky130-hd;
          # The ASAP7 TT Liberty files of the three Vt classes, the tech LEF and the cell LEF files (`nix/asap7.nix`).
          SC_ASAP7 = self.packages.${pkgs.stdenv.hostPlatform.system}.asap7;
          # The ASAP7 TT current-source (CCS) Liberty files of the three Vt classes (`nix/asap7-ccs.nix`).
          SC_ASAP7_CCS = self.packages.${pkgs.stdenv.hostPlatform.system}.asap7-ccs;
          # The ASAP7 L, R and SL Liberty files, cell LEF files and tech LEF of the ISPD 2026
          # contest (`nix/asap7-ispd26.nix`).
          SC_ASAP7_ISPD26 = self.packages.${pkgs.stdenv.hostPlatform.system}.asap7-ispd26;
          # The efabless sky130 SRAM macros (LEF, Liberty, logs): the data behind the abstract
          # SRAM views.
          SC_SKY130_SRAM = self.packages.${pkgs.stdenv.hostPlatform.system}.sky130-sram;
          # The sky130 I/O cells `sky130_ef_io` (LEF, Liberty) and the IHP sg13g2 I/O cells
          # (technology LEF, I/O LEF, bond pad LEF, Liberty): the data of the I/O roles.
          SC_SKY130_IO = self.packages.${pkgs.stdenv.hostPlatform.system}.sky130-io;
          SC_IHP_IO = self.packages.${pkgs.stdenv.hostPlatform.system}.ihp-io;
          # The ICsprout55 55 nm open PDK (technology LEF, cell LEF, TT Liberty of the three Vt classes,
          # I/O cells) and three of its SRAM macros (`nix/icsprout55.nix`, `nix/icsprout55-sram.nix`).
          SC_ICS55 = self.packages.${pkgs.stdenv.hostPlatform.system}.icsprout55;
          SC_ICS55_SRAM = self.packages.${pkgs.stdenv.hostPlatform.system}.icsprout55-sram;
          # The interconnect model files of open kits (`nix/open-tech.nix`).
          SC_OPEN_TECH = self.packages.${pkgs.stdenv.hostPlatform.system}.open-tech;
          # The OpenROAD pad test `skywater130_coyote_tc`: the reference of the I/O ring gate.
          SC_OPENROAD_PAD_TEST = self.packages.${pkgs.stdenv.hostPlatform.system}.openroad-pad-test;
          # The wrapper of the sccache builds; the hook below unsets it for mbx. The cache
          # directory and size of sccache come from the environment (CI sets them in the runner unit).
          RUSTC_WRAPPER = "${rustcWrapper}";
          # `SILICONCRAFT_BUILD_CACHE` picks the build cache: `mbx` or `sccache`. Unset, it is
          # sccache in a GitHub Actions job (its hosts keep an sccache store) and mbx everywhere
          # else; the hook exports the choice, so nested shells (`nix develop .#synth` inside a run)
          # make the same one.
          # With mbx, every `cargo` runs through the Cargo shim of mbx and the sccache wrapper is
          # off: mbx caches no Rust compilation while another `RUSTC_WRAPPER` is set. The shell says
          # so on stderr. An unknown value, or an mbx that does not run, ends the shell with an
          # error: there is no fallback to sccache.
          # `MBX_TARGET_VIEWS=0`: `target/` stays a folder of the checkout. By default mbx moves it
          # into its cache and deletes the least recently used ones over a budget, also while a
          # program started from it runs.
          shellHook = ''
            if [ "''${SILICONCRAFT_BUILD_CACHE+set}" != set ]; then
              if [ "''${GITHUB_ACTIONS:-}" = true ]; then
                SILICONCRAFT_BUILD_CACHE=sccache
              else
                SILICONCRAFT_BUILD_CACHE=mbx
              fi
            fi
            export SILICONCRAFT_BUILD_CACHE
            case "$SILICONCRAFT_BUILD_CACHE" in
              mbx)
                if ! "${mbx}/bin/mbx" --version >/dev/null 2>&1; then
                  echo "dev shell: SILICONCRAFT_BUILD_CACHE=mbx, but ${mbx}/bin/mbx does not run" >&2
                  exit 1
                fi
                unset RUSTC_WRAPPER
                export MBX_TARGET_VIEWS="''${MBX_TARGET_VIEWS:-0}"
                PATH="${mbx}/libexec/mbx:$PATH"
                echo "dev shell: build cache mbx ($("${mbx}/bin/mbx" --version)), store ''${MBX_CACHE_DIR:-the mbx default}" >&2
                ;;
              sccache) ;;
              *)
                echo "dev shell: SILICONCRAFT_BUILD_CACHE=$SILICONCRAFT_BUILD_CACHE is unknown; the build caches are: mbx, sccache" >&2
                exit 1
                ;;
            esac
          '';
          CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS = "-C link-arg=-fuse-ld=mold";
          CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUSTFLAGS = "-C link-arg=-fuse-ld=mold";
        } // pkgs.lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux {
          LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath nativeLibraries;
          # The software Vulkan adapter (Mesa lavapipe) for the render test of the clock tree layer in
          # `sc-ui`. Only the file is named here: `cargo xtask ci` gives it to the tests as
          # `VK_ICD_FILENAMES`, so the workstation run from this shell keeps the real GPU.
          SC_LVP_ICD = "${pkgs.mesa}/share/vulkan/icd.d/lvp_icd.${pkgs.stdenv.hostPlatform.parsed.cpu.name}.json";
        });
        # The jobs on GitHub-hosted runners that only run `cargo xtask cloud` and `cargo xtask bot`
        # (they make, await and delete the VM of a run). It has no kit and no test input, so a
        # download that fails cannot keep a VM from being made or deleted.
        hosted = pkgs.mkShell {
          packages = with pkgs; [ rustc cargo mold gh git pkg-config ];
          CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS = "-C link-arg=-fuse-ld=mold";
          CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUSTFLAGS = "-C link-arg=-fuse-ld=mold";
        };
        # The default shell plus the ISPD 2005 and ISPD 2026 benchmarks (large downloads) and the contest
        # scripts with the `perl` that runs them.
        bench = default.overrideAttrs (old: {
          nativeBuildInputs = (old.nativeBuildInputs or [ ]) ++ [ pkgs.perl ];
          SC_ISPD2005 = self.packages.${pkgs.stdenv.hostPlatform.system}.ispd2005;
          SC_ISPD2005_SCRIPTS = self.packages.${pkgs.stdenv.hostPlatform.system}.ispd2005-scripts;
          SC_ISPD26 = self.packages.${pkgs.stdenv.hostPlatform.system}.ispd26;
          SC_ISPD2008 = self.packages.${pkgs.stdenv.hostPlatform.system}.ispd2008;
          SC_ISPD2008_EVAL = self.packages.${pkgs.stdenv.hostPlatform.system}.ispd2008-eval;
        });
        # The default shell plus the external references OpenSTA, OpenROAD and Yosys, which
        # `cargo xtask bench` runs as processes, and the simulators of the cell model checks, Icarus Verilog (also the simulator of `bench sec --model-check`) and Verilator
        # (nixpkgs; LGPL-3.0-only or Artistic-2.0 for Verilator, run as a process, its generated
        # C++ built and run in the work folder, never linked into our tools). Linux only.
        ref = default.overrideAttrs (old: {
          # The Python that the ORFS Makefile and its stage scripts run (`PYTHON_EXE`).
          nativeBuildInputs = (old.nativeBuildInputs or [ ]) ++ [ pkgs.python3 ];
          # zlib and lz4, which the C++ of Verilator needs to write an FST file (the waveform reader measurement).
          buildInputs = (old.buildInputs or [ ]) ++ [ pkgs.zlib pkgs.lz4 ];
          SC_ORFS = self.packages.${pkgs.stdenv.hostPlatform.system}.orfs;
          SC_OPENSTA = self.packages.${pkgs.stdenv.hostPlatform.system}.opensta;
          SC_OPENROAD = self.packages.${pkgs.stdenv.hostPlatform.system}.openroad;
          SC_YOSYS = self.packages.${pkgs.stdenv.hostPlatform.system}.yosys;
          # The ABC of berkeley-abc, for `cargo xtask oracle logic`.
          SC_ABC = self.packages.${pkgs.stdenv.hostPlatform.system}.abc;
          SC_RIC3 = self.packages.${pkgs.stdenv.hostPlatform.system}.ric3;
          SC_MOCKTURTLE = self.packages.${pkgs.stdenv.hostPlatform.system}.mockturtle-driver;
          # The EPFL suite: the AIGER files of the inputs of `cargo xtask oracle logic`.
          SC_EPFL = self.packages.${pkgs.stdenv.hostPlatform.system}.epfl;
          SC_SKY130_MODELS = self.packages.${pkgs.stdenv.hostPlatform.system}.sky130-models;
          SC_SKY130_SPICE = self.packages.${pkgs.stdenv.hostPlatform.system}.sky130-spice;
          SC_NGSPICE = pkgs.ngspice;
          SC_ASAP7_SPICE = self.packages.${pkgs.stdenv.hostPlatform.system}.asap7-spice;
          SC_IVERILOG = pkgs.iverilog;
          SC_VERILATOR = pkgs.verilator;
          SC_IBEX = self.packages.${pkgs.stdenv.hostPlatform.system}.ibex-src;
          SC_COMMON_CELLS = self.packages.${pkgs.stdenv.hostPlatform.system}.common-cells-src;
          SC_RTL_BENCH = self.packages.${pkgs.stdenv.hostPlatform.system}.rtl-bench;
          SC_EQUIV_TOOLS = "${self.packages.${pkgs.stdenv.hostPlatform.system}.equiv-tools}/equiv-tools.json";
          # The pinned workers: `cargo xtask bench corpus pnr` runs our flow from RTL.
          SC_WORKERS = "${self.packages.${pkgs.stdenv.hostPlatform.system}.sc-workers}/workers.json";
        });
        # The default shell plus the tools of the bit-vector solver `craft-bv`, all run as processes:
        # CaDiCaL, which it uses, and the reference solvers Bitwuzla (MIT) and Z3
        # (MIT) with the regression files of Bitwuzla.
        smt = default.overrideAttrs (_: {
          SC_CADICAL = "${pkgs.cadical}/bin/cadical";
          SC_BITWUZLA = "${pkgs.bitwuzla}/bin/bitwuzla";
          SC_Z3 = "${pkgs.z3}/bin/z3";
          SC_BITWUZLA_TESTS = "${pkgs.bitwuzla.src}/test/regress";
        });
        # The default shell plus `rclone` (the S3 client of `cargo xtask bench upload`, `rows` and
        # `results push`).
        nightly = default.overrideAttrs (old: {
          nativeBuildInputs = (old.nativeBuildInputs or [ ]) ++ [ pkgs.rclone ];
        });
        # The default shell plus the pinned workers (slang and abc): `SC_WORKERS` is the manifest. The
        # RTL corpus is `SC_IBEX`, `SC_EPFL`, `SC_SV_TESTS`, `SC_COMMON_CELLS` and the rtl-bench
        # suite `SC_RTL_BENCH`.
        synth = default.overrideAttrs (_: {
          SC_IBEX = self.packages.${pkgs.stdenv.hostPlatform.system}.ibex-src;
          SC_EPFL = self.packages.${pkgs.stdenv.hostPlatform.system}.epfl;
          SC_SV_TESTS = self.packages.${pkgs.stdenv.hostPlatform.system}.sv-tests;
          SC_COMMON_CELLS = self.packages.${pkgs.stdenv.hostPlatform.system}.common-cells-src;
          SC_RTL_BENCH = self.packages.${pkgs.stdenv.hostPlatform.system}.rtl-bench;
          # The sky130hd platform files (tech LEF, merged cell LEF) the kit library is built from.
          SC_ORFS = self.packages.${pkgs.stdenv.hostPlatform.system}.orfs;
          # The tools of the sign-off of our own netlists (`bench sec`).
          SC_YOSYS = self.packages.${pkgs.stdenv.hostPlatform.system}.yosys;
          SC_RIC3 = self.packages.${pkgs.stdenv.hostPlatform.system}.ric3;
          SC_WORKERS = "${self.packages.${pkgs.stdenv.hostPlatform.system}.sc-workers}/workers.json";
          # The Tracy command-line tools of `cargo xtask bench corpus profile`.
          SC_TRACY_TOOLS = self.packages.${pkgs.stdenv.hostPlatform.system}.tracy-tools;
          # The equivalence tools (slang driver, certifaiger with CaDiCaL and lrat-trim); the
          # Yosys and rIC3 are set above; the other reference tools stay in the `ref` shell.
          SC_EQUIV_TOOLS = "${self.packages.${pkgs.stdenv.hostPlatform.system}.equiv-tools}/equiv-tools.json";
        });
        # The default shell plus the tools of `cargo xtask proof`: Aeneas with Charon (built from source,
        # about half an hour) and the Lean of its library. Linux on x86-64 only.
        proof = default.overrideAttrs (_: {
          SC_AENEAS = self.packages.${pkgs.stdenv.hostPlatform.system}.aeneas;
          SC_AENEAS_LEAN = self.packages.${pkgs.stdenv.hostPlatform.system}.lean-aeneas;
        });
        # The synth shell plus the recorder of the README demo (`cargo xtask screenshots`): VHS
        # (MIT, with ttyd and a headless Chromium) records a scripted terminal session, ffmpeg
        # (run as a process) sets it on its background, and JetBrains Mono (OFL) is the font.
        demo = synth.overrideAttrs (old: {
          nativeBuildInputs = (old.nativeBuildInputs or [ ]) ++ [ pkgs.vhs pkgs.ffmpeg ];
          FONTCONFIG_FILE = pkgs.makeFontsConf { fontDirectories = [ pkgs.jetbrains-mono ]; };
        });
      });
    };
}
