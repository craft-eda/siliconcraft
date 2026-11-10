// The bits the branches agree on are wrong: they are defined in gold, so they are compared.
module dc_merge (
  input  bit e,
  input  bit [1:0] s,
  output bit [3:0] y_if, y_case, y_cond, y_agree
);
  assign y_if = 4'b1010;
  assign y_case = 4'b0110;
  assign y_cond = 4'd9;
  assign y_agree = 4'd4;
endmodule
