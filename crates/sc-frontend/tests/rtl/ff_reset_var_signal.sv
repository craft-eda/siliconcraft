// The reset value is a variable that a continuous assignment drives with a signal: not a
// constant, `RTL0206`. The asynchronous reset of a Word IR register has a constant value.
module ff_reset_var_signal (
    input  logic       clk,
    input  logic       rst_n,
    input  logic [3:0] mode,
    input  logic [3:0] d,
    output logic [3:0] q
);
  logic [3:0] r;
  assign r = mode;
  always_ff @(posedge clk or negedge rst_n) begin
    if (!rst_n) q <= r;
    else q <= d;
  end
endmodule
