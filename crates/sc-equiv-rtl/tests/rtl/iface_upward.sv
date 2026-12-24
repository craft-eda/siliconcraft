// An upward name into an interface instance of the parent, in a module that has an instance of the
// same interface: refused, not read from the own instance.
interface iface_upward_bus;
  logic [3:0] d;
  modport src(output d);
endinterface

module iface_upward_put (
    iface_upward_bus.src o,
    input logic [3:0] a
);
  assign o.d = a;
endmodule

module iface_upward_child (
    input logic [3:0] b,
    output logic [3:0] y,
    output logic [3:0] z
);
  iface_upward_bus own ();
  iface_upward_put p (.o(own), .a(b));
  assign y = x.d;
  assign z = own.d;
endmodule

module iface_upward (
    input logic [3:0] a,
    input logic [3:0] b,
    output logic [3:0] y,
    output logic [3:0] z
);
  iface_upward_bus x ();
  iface_upward_put p (.o(x), .a(a));
  iface_upward_child c (.b(b), .y(y), .z(z));
endmodule
