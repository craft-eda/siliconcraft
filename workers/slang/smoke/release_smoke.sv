// The module that the release check elaborates (`cargo xtask release-worker check`).
module release_smoke (
    input  logic       clk,
    input  logic [3:0] a,
    input  logic [3:0] b,
    output logic [4:0] sum
);
  always_ff @(posedge clk) sum <= a + b;
endmodule
