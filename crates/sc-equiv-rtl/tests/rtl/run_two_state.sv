// A two-state register without a reset: it starts at 0 (IEEE 1800-2023 Table 6-7), so it has
// no free start to pair. It loads `d_i` while `ld_i`.
module run_two_state (
    input  logic       clk_i,
    input  logic       rst_ni,
    input  logic       ld_i,
    input  logic [3:0] d_i,
    output bit   [3:0] q_o
);
  always_ff @(posedge clk_i) begin
    if (ld_i) begin
      q_o <= d_i;
    end
  end
endmodule
