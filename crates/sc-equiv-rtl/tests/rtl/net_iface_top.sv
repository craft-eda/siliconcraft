// The gold of the netlist run test of ports with a dot in their name: an interface port on the top
// module. Synthesis writes each member as one escaped identifier.
interface net_iface_top_if;
  logic [1:0] req;
  logic [1:0] rsp;
  modport sub(input req, output rsp);
endinterface

module net_iface_top (
    input logic clk_i,
    net_iface_top_if.sub s
);
  always_ff @(posedge clk_i) s.rsp <= ~s.req;
endmodule
