// A modport expression (IEEE 1800-2023 25.5.4) is refused.
interface iface_modport_expr_bus;
  logic [3:0] d;
  modport snk(input .lo(d[1:0]));
endinterface

module iface_modport_expr_get (
    iface_modport_expr_bus.snk p,
    output logic [1:0] y
);
  assign y = p.lo;
endmodule

module iface_modport_expr (
    input logic [3:0] a,
    output logic [1:0] y
);
  iface_modport_expr_bus b ();
  assign b.d = a;
  iface_modport_expr_get g (.p(b), .y(y));
endmodule
