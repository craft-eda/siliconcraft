// A name through an interface port into an interface inside it is refused: it is not the member of
// the same name of the port.
interface iface_nested_port_leaf;
  logic [3:0] d;
  modport src(output d);
endinterface

interface iface_nested_port_outer;
  logic [3:0] d;
  iface_nested_port_leaf n ();
  modport snk(input d);
endinterface

module iface_nested_port_put (
    iface_nested_port_leaf.src o,
    input logic [3:0] a
);
  assign o.d = a;
endmodule

module iface_nested_port_get (
    iface_nested_port_outer.snk p,
    output logic [3:0] y,
    output logic [3:0] z
);
  assign y = p.n.d;
  assign z = p.d;
endmodule

module iface_nested_port (
    input logic [3:0] a,
    input logic [3:0] b,
    output logic [3:0] y,
    output logic [3:0] z
);
  iface_nested_port_outer i0 ();
  iface_nested_port_put p0 (.o(i0.n), .a(a));
  assign i0.d = b;
  iface_nested_port_get g (.p(i0), .y(y), .z(z));
endmodule
