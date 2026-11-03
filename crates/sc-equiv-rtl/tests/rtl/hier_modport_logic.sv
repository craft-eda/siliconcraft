// An interface with a continuous assignment, instantiated twice with the same parameters
// (IEEE 1800-2023 25.3): the body of the second instance is not in the file.
interface hier_modport_logic_bus;
  logic [1:0] d;
  logic       e;
  assign e = ^d;
  modport src (output d);
  modport snk (input d, input e);
endinterface

module hier_modport_logic_prod (hier_modport_logic_bus.src b, input logic [1:0] a);
  assign b.d = a;
endmodule

module hier_modport_logic_cons (hier_modport_logic_bus.snk b, output logic y);
  assign y = b.e;
endmodule

module hier_modport_logic (input logic [1:0] a, input logic [1:0] c, output logic y, output logic z);
  hier_modport_logic_bus b1 ();
  hier_modport_logic_bus b2 ();
  hier_modport_logic_prod p1 (.b(b1), .a(a));
  hier_modport_logic_prod p2 (.b(b2), .a(c));
  hier_modport_logic_cons c1 (.b(b1), .y(y));
  hier_modport_logic_cons c2 (.b(b2), .y(z));
endmodule
