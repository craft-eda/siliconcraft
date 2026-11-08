// A count from an instance, of a register fed from top inputs only, converted to `int unsigned`
// (the form of `pmp_entry`): no x source reaches it, so the conversion is exact (IEEE 1800-2023
// 6.11.2).
module hier_xr_ok_cnt (input logic [3:0] in_i, output logic [1:0] cnt_o);
  assign cnt_o = in_i[3] ? 2'd3 : in_i[2] ? 2'd2 : in_i[1] ? 2'd1 : 2'd0;
endmodule

module hier_xr_ok (
    input logic clk,
    input logic rst_n,
    input logic [3:0] a,
    output int unsigned size
);
  logic [3:0] q;
  logic [1:0] t;
  always_ff @(posedge clk or negedge rst_n)
    if (!rst_n) q <= '0;
    else q <= q ^ a;
  hier_xr_ok_cnt c (.in_i({2'b11, ~q[1:0]}), .cnt_o(t));
  always_comb size = {30'b0, t} + 3;
endmodule
