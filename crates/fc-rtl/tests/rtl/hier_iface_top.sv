// Interface ports on the top module (IEEE 1800-2023 25.3, 25.5): no parent connects them, so each
// member of the modport is a port of the top. The interface has a type, a parameter expression, an
// initial value and logic of its own.
interface hier_iface_top_if #(
    parameter int W = 4,
    parameter int D = 2 * W
) (
    input logic clk
);
  typedef struct packed {
    logic [W-1:0] data;
    logic         last;
  } beat_t;
  beat_t req;
  logic [W-1:0] rsp = 4'd9;
  logic [1:0][2:0] tag;
  wire [D-1:0] both;
  logic unused;
  assign both = D'(req.data);
  modport sub(input req, input tag, output rsp);
  modport mgr(output req, output tag, input rsp, input both);
endinterface

module hier_iface_top_leaf (
    input logic clk,
    hier_iface_top_if.sub s
);
  always_ff @(posedge clk) s.rsp <= s.req.data ^ {1'b0, s.tag[1]};
endmodule

module hier_iface_top (
    input logic clk,
    hier_iface_top_if.sub s,
    hier_iface_top_if.mgr m,
    hier_iface_top_if.sub v[1:0]
);
  hier_iface_top_leaf u (
      .clk,
      .s
  );
  assign m.req.data = s.req.data & {4{s.tag[0][0]}};
  assign m.req.last = ^m.both[7:3];
  assign m.tag = {m.rsp[2:0], s.tag[0]};
  assign v[0].rsp = v[1].req.data;
  assign v[1].rsp = {v[0].tag[1], v[0].req.last};
endmodule
