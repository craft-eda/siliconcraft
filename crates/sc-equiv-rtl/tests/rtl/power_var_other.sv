// A power whose base is not the constant 2 and whose exponent is not a constant: refused.
module power_var_other (
  input  bit [3:0] e,
  output logic [7:0] p_other_base
);
  assign p_other_base = 8'd3 ** e;
endmodule
