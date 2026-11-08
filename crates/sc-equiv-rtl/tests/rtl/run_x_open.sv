// The table of `run_x_guard` read by a register loaded with the input itself: the index is 3
// for `d_i == 3`, so the obligation fails in the step after the load, and a trace shows it.
module run_x_open (
    input  logic       clk_i,
    input  logic       rst_ni,
    input  logic [1:0] d_i,
    output int unsigned y_o
);
  logic [1:0] i_q;
  logic [7:0] t [3];
  logic [7:0] r;
  assign t[0] = 8'd1;
  assign t[1] = 8'd2;
  assign t[2] = 8'd4;
  assign r = t[i_q];
  always_ff @(posedge clk_i or negedge rst_ni) begin
    if (!rst_ni) i_q <= 2'd0;
    else i_q <= d_i;
  end
  always_comb y_o = {24'b0, r};
endmodule
