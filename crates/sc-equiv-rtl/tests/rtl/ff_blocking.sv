// Blocking assignments in an always_ff block run in program order (10.4.1): `s` sees the new
// value of `t`. A clock edge on a plain `always` block is the same flip-flop.
module ff_blocking (
    input  logic       clk,
    input  logic [3:0] d,
    output logic [3:0] s,
    output logic [3:0] p
);
  logic [3:0] t;
  always_ff @(posedge clk) begin
    t = d + 4'd1;
    s = t + 4'd1;
  end
  always @(posedge clk) p <= d;
endmodule
