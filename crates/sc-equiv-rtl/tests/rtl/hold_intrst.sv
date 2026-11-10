// The reset of the register comes from logic of two inputs, not from the listed reset port.
module hold_intrst (
    input  logic clk_i,
    input  logic rst_ni,
    input  logic a_i,
    input  logic b_i,
    input  logic c_i,
    output logic y_o
);
  logic rn, q;
  assign rn = b_i & c_i;
  always_ff @(posedge clk_i or negedge rn) begin
    if (!rn) q <= 1'b0;
    else q <= q;
  end
  assign y_o = q & a_i;
endmodule
