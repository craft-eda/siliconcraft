// An interface with an output port (IEEE 1800-2023 25.3): the mapping reads only input ports.
interface hier_modport_outport_bus (output logic q);
  logic d;
  assign q = d;
  modport src (output d);
endinterface

module hier_modport_outport_leaf (hier_modport_outport_bus.src b);
  assign b.d = 1'b1;
endmodule

module hier_modport_outport (output logic y);
  hier_modport_outport_bus bus (.q(y));
  hier_modport_outport_leaf leaf (.b(bus));
endmodule
