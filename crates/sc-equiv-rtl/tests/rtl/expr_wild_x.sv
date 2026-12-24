// A right operand of `==?` that is no constant and may be x: its x bits would be wildcards.
module expr_wild_x (input logic [3:0] a, input logic c, output logic y);
  logic [1:0] p;
  assign p = c ? a[1:0] : 2'bxx;
  assign y = a ==? {2'b1?, p};
endmodule
