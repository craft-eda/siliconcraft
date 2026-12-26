#!/bin/bash
# usage: genfx.sh design outdir [extra env as VAR=val ...]
cd /home/zarubaf/work/siliconcraft/siliconcraft/.claude/worktrees/agent-aece09ee9cac037e9
B=$(find /build/cg1992/wt-target/debug/deps -maxdepth 1 -name "it-*" -type f ! -name "*.d" -executable -printf "%T@ %p\n" | sort -n | tail -1 | cut -d' ' -f2)
d=$1; out=$2; shift 2
S=/home/zarubaf/work/siliconcraft/siliconcraft/out/corpus/pulp/20261220T052004Z-sc-synth-sky130/cva6.default/views
if [ $d = cva6 ]; then
  export SC_BDD_SCLIB=/home/zarubaf/work/siliconcraft/siliconcraft/out/designs/sky130_fd_sc_hd.sclib:$S/cva6_sram_256x128.sclib:$S/cva6_sram_256x45.sclib
  export SC_BDD_PIPE="word(memory_share,memory_map,retype_array_reg,sroa,ff_extract,expand_array_get,expand_shiftx,predecode,refine_undef,csa_merge,expand_mul,lower)"
fi
env "$@" SC_BDD_WORD=/build/cg1992/$d.sw SC_BDD_OUT=$out SC_BDD_NAME=$d nix develop .#synth -c bash -c "cd crates/sc-synth && timeout 1500 $B --ignored --nocapture bdd_fixtures" 2>&1 | grep -A3 "panicked\|bdd_fixtures $d" | cut -c1-500
