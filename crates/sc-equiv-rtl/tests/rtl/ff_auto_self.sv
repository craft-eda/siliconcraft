// An automatic local whose initial value reads the variable itself, in a clocked block: the
// variable is fresh on each entry (6.21), so the read is early, not the last value.
module ff_auto_self (
    input  logic       clk,
    input  logic [3:0] d,
    output logic [3:0] q
);
  always_ff @(posedge clk) begin
    automatic logic [3:0] acc = acc + d;
    q <= acc;
  end
endmodule
