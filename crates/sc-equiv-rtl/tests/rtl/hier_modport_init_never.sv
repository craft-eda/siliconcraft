// An interface variable with an initial value, driven through a modport output (IEEE 1800-2023
// 6.8, 25.5): a bit the producer does not write reads the initial value, not x.
interface hier_modport_init_never_bus;
  logic [3:0] v = 4'h5;
  modport src (output v);
  modport snk (input v);
endinterface

module hier_modport_init_never_prod (hier_modport_init_never_bus.src b, input logic [1:0] a);
  // b.v is never written.
endmodule

module hier_modport_init_never_cons (hier_modport_init_never_bus.snk b, output logic [3:0] y);
  assign y = b.v;
endmodule

module hier_modport_init_never (input logic [1:0] a, output logic [3:0] y);
  hier_modport_init_never_bus bus ();
  hier_modport_init_never_prod p (.b(bus), .a(a));
  hier_modport_init_never_cons c (.b(bus), .y(y));
endmodule
