// Two modules with an instance of an interface that holds an interface: slang writes the inner
// instance of the first one only, so the second is refused.
interface iface_nested_shared_leaf;
  logic [3:0] d;
  modport src(output d);
  modport snk(input d);
endinterface

interface iface_nested_shared_outer;
  logic [3:0] d;
  iface_nested_shared_leaf n ();
endinterface

module iface_nested_shared_put (
    iface_nested_shared_leaf.src o,
    input logic [3:0] a
);
  assign o.d = a;
endmodule

module iface_nested_shared_get (
    iface_nested_shared_leaf.snk i,
    output logic [3:0] y
);
  assign y = i.d;
endmodule

// The direct instance is declared before the outer one here, after it in the top module.
module iface_nested_shared_child (
    input logic [3:0] a,
    input logic [3:0] b,
    output logic [3:0] y_in,
    output logic [3:0] y_di,
    output logic [3:0] y_port
);
  iface_nested_shared_leaf m0 ();
  iface_nested_shared_outer j0 ();
  iface_nested_shared_put p0 (.o(j0.n), .a(a ^ 4'd5));
  iface_nested_shared_put p1 (.o(m0), .a(b + 4'd3));
  iface_nested_shared_get g (.i(j0.n), .y(y_port));
  assign y_in = j0.n.d;
  assign y_di = m0.d;
endmodule

module iface_nested_shared (
    input logic [3:0] a,
    input logic [3:0] b,
    output logic [3:0] y_in,
    output logic [3:0] y_di,
    output logic [3:0] y_port,
    output logic [3:0] z_in,
    output logic [3:0] z_di,
    output logic [3:0] z_port
);
  iface_nested_shared_outer i0 ();
  iface_nested_shared_leaf n0 ();
  iface_nested_shared_put p0 (.o(i0.n), .a(a));
  iface_nested_shared_put p1 (.o(n0), .a(b));
  iface_nested_shared_get g (.i(i0.n), .y(y_port));
  assign y_in = i0.n.d;
  assign y_di = n0.d;
  iface_nested_shared_child c (.a, .b, .y_in(z_in), .y_di(z_di), .y_port(z_port));
endmodule
