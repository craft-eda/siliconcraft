// As `hier_xr_ok`, but the enable of the register is a division by a signal, which is x for a
// zero divisor (IEEE 1800-2023 11.4.3): the x reaches the count, so the conversion is refused.
module hier_xr_en_cnt (input logic [3:0] in_i, output logic [1:0] cnt_o);
  assign cnt_o = in_i[3] ? 2'd3 : in_i[2] ? 2'd2 : in_i[1] ? 2'd1 : 2'd0;
endmodule

module hier_xr_en (
    input logic clk,
    input logic rst_n,
    input logic [3:0] a,
    input logic [3:0] b,
    output int unsigned size
);
  logic [3:0] q;
  logic [1:0] t;
  logic en;
  assign en = (a / b) != 4'd0;
  always_ff @(posedge clk or negedge rst_n)
    if (!rst_n) q <= '0;
    else if (en) q <= q ^ a;
  hier_xr_en_cnt c (.in_i(q), .cnt_o(t));
  always_comb size = {30'b0, t} + 3;
endmodule
