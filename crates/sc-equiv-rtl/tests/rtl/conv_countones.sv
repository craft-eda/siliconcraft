// A bit count of a two-state value that may be x gives x in every result bit.
module conv_countones (input bit [1:0] s, output bit [3:0] n, output bit [3:0] o);
  logic [7:0] xl;
  assign xl = {6'b0, s[1], 1'bx};
  bit [7:0] m;
  assign m = xl;
  assign n = 4'($countones(m));
  assign o = 4'($onehot0(m));
endmodule
