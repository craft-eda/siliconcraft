// Two instances of one interface with the same parameters, each used through a modport
// (IEEE 1800-2023 25.5): slang writes the body of the second instance as a link to the first.
interface hier_modport_two_bus #(parameter int W = 2);
  logic [W-1:0] d;
  modport src (output d);
  modport snk (input d);
endinterface

module hier_modport_two_prod (hier_modport_two_bus.src b, input logic [1:0] a);
  assign b.d = a;
endmodule

module hier_modport_two_cons (hier_modport_two_bus.snk b, output logic [1:0] y);
  assign y = ~b.d;
endmodule

module hier_modport_two (input logic [1:0] a, input logic [1:0] c, output logic [1:0] y, output logic [1:0] z);
  hier_modport_two_bus b1 ();
  hier_modport_two_bus b2 ();
  hier_modport_two_prod p1 (.b(b1), .a(a));
  hier_modport_two_prod p2 (.b(b2), .a(c));
  hier_modport_two_cons c1 (.b(b1), .y(y));
  hier_modport_two_cons c2 (.b(b2), .y(z));
endmodule
