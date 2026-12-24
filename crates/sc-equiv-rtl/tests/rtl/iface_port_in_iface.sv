// An interface that has an interface port of its own is refused, also when the module that
// instantiates it has a port of the same name.
interface iface_port_in_iface_bus;
  logic d;
  modport snk(input d);
endinterface

interface iface_port_in_iface_wrap (
    iface_port_in_iface_bus.snk b
);
  logic e;
  assign e = ~b.d;
  modport snk(input e);
endinterface

module iface_port_in_iface_mid (
    iface_port_in_iface_bus.snk b,
    iface_port_in_iface_bus.snk c,
    output logic y
);
  iface_port_in_iface_wrap w (.b(c));
  assign y = w.e ^ b.d;
endmodule

module iface_port_in_iface (
    input logic a,
    input logic k,
    output logic y
);
  iface_port_in_iface_bus p ();
  iface_port_in_iface_bus q ();
  assign p.d = a;
  assign q.d = k;
  iface_port_in_iface_mid m (.b(p), .c(q), .y(y));
endmodule
