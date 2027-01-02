// An interface port passed on to a submodule, and a register in a module that reads one modport
// and drives another (IEEE 1800-2023 25.5).
interface hier_modport_fwd_bus;
  logic [1:0] req;
  logic       ack;
  modport m (output req, input ack);
  modport s (input req, output ack);
endinterface

module hier_modport_fwd_leaf (hier_modport_fwd_bus.m b, input logic [1:0] a, input logic g);
  assign b.req = a;
  logic seen;
  assign seen = b.ack & g;
endmodule

module hier_modport_fwd_mid (hier_modport_fwd_bus.m b, input logic [1:0] a, input logic g);
  hier_modport_fwd_leaf leaf (.b(b), .a(a), .g(g));
endmodule

module hier_modport_fwd (input logic [1:0] a, input logic g, output logic [1:0] r);
  hier_modport_fwd_bus bus ();
  hier_modport_fwd_mid mid (.b(bus.m), .a(a), .g(g));
  assign bus.ack = g;
  assign r = bus.req;
endmodule
