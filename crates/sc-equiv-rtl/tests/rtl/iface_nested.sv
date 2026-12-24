// An interface instance inside an interface, declared before a direct instance of the same
// interface that owns the shared body (IEEE 1800-2023 23.6, 25.3).
interface iface_nested_leaf;
  logic [3:0] d;
  modport src(output d);
  modport snk(input d);
endinterface

interface iface_nested_outer;
  logic [3:0] d;
  iface_nested_leaf n ();
endinterface

module iface_nested_put (
    iface_nested_leaf.src o,
    input logic [3:0] a
);
  assign o.d = a;
endmodule

module iface_nested_get (
    iface_nested_leaf.snk i,
    output logic [3:0] y
);
  assign y = i.d;
endmodule

module iface_nested (
    input logic [3:0] a,
    input logic [3:0] b,
    output logic [3:0] y_in,
    output logic [3:0] y_di,
    output logic [3:0] y_port
);
  iface_nested_outer i0 ();
  iface_nested_leaf n0 ();
  iface_nested_put p0 (.o(i0.n), .a(a));
  iface_nested_put p1 (.o(n0), .a(b));
  iface_nested_get g (.i(i0.n), .y(y_port));
  assign y_in = i0.n.d;
  assign y_di = n0.d;
endmodule
