// An edge mixed with a signal without one in the event list: not supported.
module ff_mixed_level (
    input  logic       clk,
    input  logic       a,
    input  logic [3:0] d,
    output logic [3:0] q
);
  always @(posedge clk or a) q <= d;
endmodule
