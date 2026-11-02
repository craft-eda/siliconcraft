// The bound of a loop reads a variable that a nonblocking assignment wrote earlier in the block.
// The read sees the value before the block, not 2, so the bound is not a constant.
module ff_loop_nb_bound (
    input  logic       clk,
    input  logic [3:0] d,
    output logic [3:0] n,
    output logic [3:0] q
);
  always_ff @(posedge clk) begin
    n <= 4'd2;
    for (int i = 0; i < n; i++) q[i] <= d[i];
  end
endmodule
