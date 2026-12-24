// The only instance of an interface with logic, inside another interface (IEEE 1800-2023
// 25.3): its logic is mapped.
interface iface_nested_logic_leaf;
  logic [3:0] d, v;
  assign v = ~d;
  modport src(output d);
endinterface

interface iface_nested_logic_outer;
  logic [3:0] w;
  iface_nested_logic_leaf n ();
  assign w = n.v ^ {n.d[2:0], 1'b0};
endinterface

module iface_nested_logic_put (
    iface_nested_logic_leaf.src o,
    input logic [3:0] a
);
  assign o.d = a;
endmodule

module iface_nested_logic (
    input logic [3:0] a,
    output logic [3:0] y,
    output logic [3:0] z
);
  iface_nested_logic_outer i ();
  iface_nested_logic_put p (.o(i.n), .a(a));
  assign y = i.n.v;
  assign z = i.w;
endmodule
