// Two-state registers without a reset: `h` loads a constant, `k` reads `h`.
module seq_sweep_two_state (
    input  bit clk,
    output bit h,
    output bit k
);
  always_ff @(posedge clk) begin
    h <= 1'b1;
    k <= h;
  end
endmodule
