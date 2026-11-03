// An interface port without a modport (IEEE 1800-2023 25.5): the direction of its members is
// not known.
interface hier_modport_nomp_bus;
  logic d;
endinterface

module hier_modport_nomp_leaf (hier_modport_nomp_bus b, output logic y);
  assign y = b.d;
endmodule

module hier_modport_nomp (input logic a, output logic y);
  hier_modport_nomp_bus bus ();
  assign bus.d = a;
  hier_modport_nomp_leaf leaf (.b(bus), .y(y));
endmodule
