// A name into an interface instance of a child module, in a module that has an instance of the same
// interface: refused, not read from the own instance.
interface iface_downward_bus;
  logic [3:0] d;
  modport src(output d);
endinterface

module iface_downward_put (
    iface_downward_bus.src o,
    input logic [3:0] a
);
  assign o.d = a;
endmodule

module iface_downward_child (
    input logic [3:0] b
);
  iface_downward_bus own ();
  iface_downward_put p (.o(own), .a(b));
endmodule

module iface_downward (
    input logic [3:0] a,
    input logic [3:0] b,
    output logic [3:0] y,
    output logic [3:0] z
);
  iface_downward_child c (.b(b));
  iface_downward_bus x ();
  iface_downward_put p (.o(x), .a(a));
  assign y = c.own.d;
  assign z = x.d;
endmodule
