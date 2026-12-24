// An array of an interface with logic of its own whose elements are assigned by name: slang
// writes a body for each element, so the logic of each is mapped.
interface iface_arr_own_bus;
  logic [3:0] d;
  logic v;
  assign v = |d;
  modport snk(input d, input v);
endinterface

module iface_arr_own_get (
    iface_arr_own_bus.snk p[0:1],
    output logic [1:0] y
);
  assign y = {p[0].v, p[1].v};
endmodule

module iface_arr_own (
    input logic [7:0] a,
    output logic [1:0] y
);
  iface_arr_own_bus x[0:1] ();
  assign x[0].d = a[3:0] & {4{a[7]}};
  assign x[1].d = a[7:4] & {4{a[0]}};
  iface_arr_own_get g (.p(x), .y(y));
endmodule
