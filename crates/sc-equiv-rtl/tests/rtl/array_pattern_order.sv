// A positional pattern gives the first listed value to the first declared element: index 0 of
// [0:3], index 3 of [3:0] (IEEE 1800-2023 10.9.1).
module array_pattern_order (
  input  logic [3:0] a,
  input  logic [3:0] b,
  input  logic [3:0] c,
  input  logic [3:0] d,
  output logic [3:0] asc0, asc3, desc3, desc0
);
  logic [3:0] asc [0:3];
  logic [3:0] desc [3:0];
  assign asc = '{a, b, c, d};
  assign desc = '{a, b, c, d};
  assign asc0 = asc[0];
  assign asc3 = asc[3];
  assign desc3 = desc[3];
  assign desc0 = desc[0];
endmodule
