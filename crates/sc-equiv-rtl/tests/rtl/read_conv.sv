// The kinds of conversion: implicit, propagated, explicit, streaming and bitstream
// (IEEE 1800-2023 6.24, 11.6, 11.4.14).
module read_conv (
  input  logic [3:0]  a,
  input  logic [3:0]  b,
  input  logic [7:0]  c,
  output logic [7:0]  w,
  output logic [7:0]  p,
  output logic [7:0]  x,
  output logic [15:0] s,
  output logic [63:0] bs
);
  int unsigned arr [2];
  typedef logic [63:0] w64_t;
  assign w = a;
  assign p = a + b;
  assign x = 8'(a);
  assign s = {<<4{c}};
  assign bs = w64_t'(arr);
endmodule
