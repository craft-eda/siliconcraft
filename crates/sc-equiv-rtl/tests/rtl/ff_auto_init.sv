// An automatic block local with an initial value in a block of nonblocking assignments: the
// initial value is a blocking assignment at block entry (6.21), read at its current value.
module ff_auto_init (
    input  logic       clk,
    input  logic [3:0] d,
    output logic [3:0] q
);
  always_ff @(posedge clk) begin
    automatic logic [3:0] t = d + 4'd1;
    q <= t;
  end
endmodule
