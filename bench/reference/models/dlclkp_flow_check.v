// Harness of the flow check of the clock gate model (`bench/reference/sec-icg.ys`,
// `cargo xtask bench sec --model-check`). `icg_a` and `icg_b` are two copies of the model after
// x-propagation, with the ports <name>_d (value) and <name>_x (x mask). The clock is defined; the
// gate input may be x. The encoding rule of the x-propagation holds at the inputs: where the x
// mask is set, the value is 0.
module flow_check (
    input clk,
    input gate_d,
    input gate_x
);
  wire gd = gate_d & ~gate_x;
  wire a_d, a_x, b_d, b_x;
  icg_a a (
      .CLK_d(clk),
      .CLK_x(1'b0),
      .GATE_d(gd),
      .GATE_x(gate_x),
      .GCLK_d(a_d),
      .GCLK_x(a_x)
  );
  icg_b b (
      .CLK_d(clk),
      .CLK_x(1'b0),
      .GATE_d(gd),
      .GATE_x(gate_x),
      .GCLK_d(b_d),
      .GCLK_x(b_x)
  );
  always @* gclk_same : assert (a_d == b_d && a_x == b_x);
endmodule
