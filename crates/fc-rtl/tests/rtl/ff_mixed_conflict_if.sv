// One variable written by a blocking assignment on one branch and a nonblocking one on the other.
module ff_mixed_conflict_if (
    input  logic       clk,
    input  logic       a,
    input  logic [3:0] x,
    input  logic [3:0] y,
    output logic [3:0] q
);
  always_ff @(posedge clk) begin
    if (a) q = x;
    else q <= y;
  end
endmodule
