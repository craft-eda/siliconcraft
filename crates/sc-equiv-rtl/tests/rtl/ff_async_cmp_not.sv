// `~` of a widened reset has ones above the bit and is always true (IEEE 1800-2023 11.4.8, 11.6.1).
module ff_async_cmp_not (
  input  logic       clk,
  input  logic       rst_n,
  input  logic [3:0] d,
  output logic [3:0] q
);
  always_ff @(posedge clk or negedge rst_n)
    if (~int'(rst_n)) q <= 4'h0;
    else q <= d;
endmodule
