# The sky130 HD library of the kit. `load_library tt` builds the compiled library of one corner
# from its Liberty file, the technology LEF and the cell LEF files, and loads it. The corners are
# tt (typical, 25 C, 1.80 V), ss (slow, 100 C, 1.60 V) and ff (fast, -40 C, 1.95 V).
set cell_lefs [glob -types f sky130hd/cells/*.lef]

set liberty [dict create \
    tt sky130hd/sky130_fd_sc_hd__tt_025C_1v80.lib \
    ss sky130hd/sky130_fd_sc_hd__ss_100C_1v60.lib \
    ff sky130hd/sky130_fd_sc_hd__ff_n40C_1v95.lib]

proc load_library {corner} {
    global liberty cell_lefs
    lib.build -liberty [dict get $liberty $corner] \
        -tech_lef sky130hd/sky130_fd_sc_hd__nom.tlef -cell_lefs $cell_lefs \
        -out out/$corner.sclib -label build
    lib.load -corner $corner -sclib out/$corner.sclib -label load
}
