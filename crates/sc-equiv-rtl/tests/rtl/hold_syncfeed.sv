// A hold-only register `p` with a synchronous reset feeds the register `u` that has no reset:
// `u` reads the arbitrary start value of `p` at step 0.
module hold_syncfeed (
    input  logic clk_i,
    input  logic rst_ni,
    output logic y_o
);
  logic p, u;
  always_ff @(posedge clk_i) begin
    if (!rst_ni) p <= 1'b0;
    else p <= p;
  end
  always_ff @(posedge clk_i) begin
    u <= p;
  end
  assign y_o = u;
endmodule
