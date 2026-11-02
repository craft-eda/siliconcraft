// One variable written by a blocking and by a nonblocking assignment, in sequence.
module ff_mixed_conflict (
    input  logic       clk,
    input  logic [3:0] x,
    input  logic [3:0] y,
    output logic [3:0] q,
    output logic [3:0] r
);
  always_ff @(posedge clk) begin
    q = x;
    q <= y;
    r <= q;
  end
endmodule
