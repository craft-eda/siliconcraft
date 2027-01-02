// The next value is the constant 1, equal to the reset value: the register is always 1.
module hold_constd (
    input  logic clk_i,
    input  logic rst_ni,
    input  logic a_i,
    output logic y_o
);
  logic q;
  always_ff @(posedge clk_i or negedge rst_ni) begin
    if (!rst_ni) q <= 1'b1;
    else q <= 1'b1;
  end
  assign y_o = q & a_i;
endmodule
