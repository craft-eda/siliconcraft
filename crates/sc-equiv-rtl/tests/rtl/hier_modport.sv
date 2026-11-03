// An interface with a modport used by a module port (IEEE 1800-2023 25.4, 25.5).
interface hier_modport_bus (input logic clk);
  logic [3:0] data;
  logic       valid;
  modport src (output data, output valid, input clk);
  modport snk (input data, input valid);
endinterface

module hier_modport_prod (hier_modport_bus.src b, input logic [3:0] a);
  assign b.data = a;
  assign b.valid = |a;
endmodule

module hier_modport_cons (hier_modport_bus.snk b, output logic [3:0] y, output logic v);
  assign y = ~b.data;
  assign v = b.valid;
endmodule

module hier_modport (input logic clk, input logic [3:0] a, output logic [3:0] y, output logic v);
  hier_modport_bus bus (.clk(clk));
  hier_modport_prod p (.b(bus), .a(a));
  hier_modport_cons c (.b(bus), .y(y), .v(v));
endmodule
