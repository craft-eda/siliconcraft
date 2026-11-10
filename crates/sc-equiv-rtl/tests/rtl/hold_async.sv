// The gold of the hold-constant sign-off tests: a register with an asynchronous reset to 0 that
// only holds its value. It stays 0, so `y_o` is 0.
module hold_async (
    input  logic clk_i,
    input  logic rst_ni,
    input  logic a_i,
    output logic y_o
);
  logic q;
  always_ff @(posedge clk_i or negedge rst_ni) begin
    if (!rst_ni) q <= 1'b0;
    else q <= q;
  end
  assign y_o = q & a_i;
endmodule
