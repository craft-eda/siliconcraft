// An interface wire driven through a modport output by one module and read by another (IEEE
// 1800-2023 25.5, 6.5): the member is a net, so a bit nobody drives is undriven, not x.
interface hier_modport_wire_bus;
  wire [3:0] w;
  modport src (output w);
  modport snk (input w);
endinterface

module hier_modport_wire_prod (hier_modport_wire_bus.src b, input logic [1:0] a);
  assign b.w[1:0] = a;
endmodule

module hier_modport_wire_cons (hier_modport_wire_bus.snk b, output logic [3:0] y);
  assign y = b.w;
endmodule

module hier_modport_wire (input logic [1:0] a, output logic [3:0] y);
  hier_modport_wire_bus bus ();
  hier_modport_wire_prod p (.b(bus), .a(a));
  hier_modport_wire_cons c (.b(bus), .y(y));
endmodule
