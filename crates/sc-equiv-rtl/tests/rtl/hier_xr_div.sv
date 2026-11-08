// The count comes from a division inside the instance: an x source in the callee reaches the
// output, so the conversion in the parent is refused.
module hier_xr_div_cnt (input logic [3:0] in_i, input logic [3:0] d_i, output logic [1:0] cnt_o);
  logic [3:0] r;
  assign r = in_i / d_i;
  assign cnt_o = r[1:0];
endmodule

module hier_xr_div (input logic [3:0] a, input logic [3:0] b, output int unsigned size);
  logic [1:0] t;
  hier_xr_div_cnt c (.in_i(a), .d_i(b), .cnt_o(t));
  always_comb size = {30'b0, t} + 3;
endmodule
