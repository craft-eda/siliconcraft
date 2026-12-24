// A reset compared with 2 is never at that value: the block has no reset test.
module ff_async_cmp_two (
  input  logic       clk,
  input  logic       rst_n,
  input  logic [3:0] d,
  output logic [3:0] q
);
  always_ff @(posedge clk or negedge rst_n)
    if (rst_n == 2) q <= 4'h0;
    else q <= d;
endmodule
