// A table of three entries read by a registered index, converted to a two-state output. The
// read is x for the index 3, so the conversion is an obligation. The register is loaded with a
// clamped input, so the index is never 3 after the reset: the obligation holds in every
// reachable state, by an invariant of the register alone (no combinational reason).
module run_x_guard (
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
    else i_q <= (d_i == 2'd3) ? 2'd0 : d_i;
  end
  always_comb y_o = {24'b0, r};
endmodule
