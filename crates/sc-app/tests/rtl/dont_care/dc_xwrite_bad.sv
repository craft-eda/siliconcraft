// The elements that the defined bit of the index excludes are overwritten.
module dc_xwrite (
  input  bit e,
  input  bit [1:0] s,
  input  bit [3:0] d,
  output bit [3:0] e0, e1, e2, e3
);
  assign e0 = d;
  assign e1 = d;
  assign e2 = d;
  assign e3 = d;
endmodule
