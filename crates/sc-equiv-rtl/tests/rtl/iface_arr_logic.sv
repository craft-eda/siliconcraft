// An array of an interface with logic of its own whose elements share one body in the slang
// output: the logic names the signals of the first element only, so the mapping refuses it.
interface iface_arr_logic_bus;
  logic [3:0] d;
  logic v;
  assign v = |d;
  modport src(output d);
  modport snk(input d, input v);
endinterface

module iface_arr_logic_put (
    iface_arr_logic_bus.src p,
    input logic [3:0] a
);
  assign p.d = a;
endmodule

module iface_arr_logic_get (
    iface_arr_logic_bus.snk p[0:1],
    output logic [1:0] y
);
  assign y = {p[0].v, p[1].v};
endmodule

module iface_arr_logic (
    input logic [7:0] a,
    output logic [1:0] y
);
  iface_arr_logic_bus x[0:1] ();
  iface_arr_logic_put p0 (.p(x[0]), .a(a[3:0]));
  iface_arr_logic_put p1 (.p(x[1]), .a(a[7:4]));
  iface_arr_logic_get g (.p(x), .y(y));
endmodule
