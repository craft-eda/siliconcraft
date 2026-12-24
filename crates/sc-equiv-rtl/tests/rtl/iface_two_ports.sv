// Several interface ports on one interface type (IEEE 1800-2023 25.5): the ports connected in
// another order than the interfaces are declared, one interface on two ports, and members of a
// later instance read by name in the module that declares it.
interface iface_two_ports_bus;
  logic [3:0] d;
  modport src(output d);
  modport snk(input d);
endinterface

module iface_two_ports_sub (
    iface_two_ports_bus.snk p,
    iface_two_ports_bus.snk q,
    output logic [4:0] y
);
  assign y = {1'b0, p.d} - {1'b0, q.d};
endmodule

module iface_two_ports_fwd (
    iface_two_ports_bus.snk p,
    iface_two_ports_bus.snk q,
    output logic [4:0] y
);
  iface_two_ports_sub s (.p(q), .q(p), .y(y));
endmodule

module iface_two_ports_cp (
    iface_two_ports_bus.snk i,
    iface_two_ports_bus.src o
);
  assign o.d = i.d + 4'd1;
endmodule

module iface_two_ports (
    input logic [3:0] a,
    input logic [3:0] b,
    output logic [4:0] y_swap,
    output logic [4:0] y_order,
    output logic [4:0] y_same,
    output logic [4:0] y_fwd,
    output logic [3:0] y_cp,
    output logic [3:0] y_name
);
  iface_two_ports_bus x ();
  iface_two_ports_bus y ();
  iface_two_ports_bus z ();
  assign x.d = a;
  assign y.d = b;
  iface_two_ports_sub s0 (.p(y), .q(x), .y(y_swap));
  iface_two_ports_sub s1 (.p(x), .q(y), .y(y_order));
  iface_two_ports_sub s2 (.p(x), .q(x), .y(y_same));
  iface_two_ports_fwd f (.p(x), .q(y), .y(y_fwd));
  iface_two_ports_cp c (.i(y), .o(z));
  assign y_cp = z.d;
  assign y_name = y.d ^ x.d;
endmodule
