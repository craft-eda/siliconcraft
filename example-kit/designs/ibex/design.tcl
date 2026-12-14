# The design of flow.tcl and the step scripts: the minimal configuration of the Ibex RISC-V core
# (about 11 000 cells), from the PULP benchmark suite. files.tcl holds its file list.
source files.tcl

# The name of the written netlist and layout, and the standard cell utilisation of the core.
set name ibex
set utilisation 0.5

# Reads the RTL, elaborates the top module and reads the constraints.
proc read_design {} {
    global sources headers include_dirs defines
    read -sources $sources -headers $headers -include_dirs $include_dirs -defines $defines \
        -compilation_unit single -label rtl
    elaborate -top ibex_minimal_synth -label elaborate
    io.read_sdc -files designs/ibex/ibex.sdc -label constraints
}
