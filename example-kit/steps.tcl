# The steps from a synthesized netlist to a routed layout on the sky130 HD library, one
# procedure each. counter.tcl and flow.tcl call them in order; the scripts of single steps call
# one each.

# The die, the rows, the tracks, the well taps and the power grid, at a standard cell
# utilisation of `utilisation`.
proc floorplan {utilisation} {
    floorplan.init -utilisation $utilisation -aspect_ratio 1.0 -core_margin_um 5.0 \
        -site unithd -io_layers_horizontal met3 -io_layers_vertical met2 -pins none -label init
    floorplan.tapcells -tap_master sky130_fd_sc_hd__tapvpwrvgnd_1 -distance_um 14.0 \
        -label taps
    floorplan.supply_nets -label supply -nets {
        {name VPWR use power pins {VPWR VPB}}
        {name VGND use ground pins {VGND VNB}}
    }
    floorplan.pdn_plan -label pdn_plan
    floorplan.pdn -label pdn
    floorplan.pdn_check -require clean -label pdn_check
}

# The clock buffers of the trees. The trees use the clock buffers of the library: it marks no
# cell for clock use. The trial tree before the repair and the trees after it take the same.
proc clock_cells {} {
    knob set cts.cells {sky130_fd_sc_hd__clkbuf_4 sky130_fd_sc_hd__clkbuf_8}
}

# A tie cell for each of its loads, global placement on the routing grid of route.global, the
# I/O pins by the placed cells, the clock arrival at the clock gates from a trial tree, the
# design rule and setup repair, and a legal placement.
proc place {} {
    place.split_ties -label split_ties
    # Stopped early: the pins need rough places only, and the second placement goes on from here.
    place.global -init center -tile_um 6.9 -min_layer met1 -max_layer met5 -label coarse \
        -knobs {place.global.overflow_stop 0.5}
    floorplan.place_pins -method assign -anchor net -label pins
    place.global -init current -tile_um 6.9 -min_layer met1 -max_layer met5 -label global
    floorplan.place_pins -method assign -anchor net -label pins_again
    place.legalize -scope all -label legalize
    place.detailed -label detailed
    clock_cells
    cts.annotate -label gate_arrivals
    optimize -legalize_changed true -label repair
    place.legalize -scope illegal -label legalize_new
}

# The clock trees, the clock latency at the ports, and the repair of design rules, setup and
# hold with the propagated clocks.
proc clock_tree {} {
    clock_cells
    cts.build -label build
    cts.refine -label refine
    timing.set_io_latency -label io_latency
    optimize -stage post_cts -phases {design_rules setup hold} -legalize_changed true \
        -label repair
    place.check -require legal -label check
}

# Global and detailed routing, the antenna check and the filler cells.
proc route {} {
    route.global -min_layer met1 -max_layer met5 -tile_um 6.9 -label global
    route.detailed -label detailed
    route.antenna_check -require report -label antenna
    finish.fillers -label fillers \
        -filler_masters {sky130_fd_sc_hd__fill_1 sky130_fd_sc_hd__fill_2 \
                         sky130_fd_sc_hd__fill_4 sky130_fd_sc_hd__fill_8} \
        -decap_masters {sky130_fd_sc_hd__decap_4 sky130_fd_sc_hd__decap_8}
}

# The timing summary and the power of the design with the clocks through their trees, and its
# netlist and layout as `out/<name>.v` and `out/<name>.def`.
proc reports {name} {
    timing.summary -label timing
    power.report -label power
    io.write_verilog -hierarchy stored -out out/$name.v -label verilog
    io.write_def -def_version 5.8 -out out/$name.def -label def
}
