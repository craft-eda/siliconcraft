// A modport with an inout member (IEEE 1800-2023 25.5).
interface hier_modport_inout_bus;
  wire d;
  modport p (inout d);
endinterface

module hier_modport_inout_leaf (hier_modport_inout_bus.p b);
endmodule

module hier_modport_inout (output logic y);
  hier_modport_inout_bus bus ();
  hier_modport_inout_leaf leaf (.b(bus.p));
  assign y = 1'b0;
endmodule
