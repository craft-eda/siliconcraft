// A bit count of a four-state value that may be x is still refused (`EQV0120`).
module conv_countones_four (input bit [1:0] s, output bit [3:0] n);
  logic [7:0] xl;
  assign xl = {6'b0, s[1], 1'bx};
  assign n = 4'($countones(xl));
endmodule
