// A signed reset is sign-extended: as a 1 it is -1, which is no 1 (IEEE 1800-2023 11.8.2).
module ff_async_cmp_sext (
  input  logic       clk,
  input  logic       rst_n,
  input  logic [3:0] d,
  output logic [3:0] q
);
  logic signed r;
  assign r = rst_n;
  always_ff @(posedge clk or negedge r)
    if (r != 32'sd1) q <= 4'h0;
    else q <= d;
endmodule
