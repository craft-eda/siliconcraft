// Negative controls: an index off by one and a reversed range read other elements. The whole
// array assignment of f to r copies the first element of f to the first element of r, which is
// r[3] for the range [3:0].
module array_neg (
    input  logic [1:0] i,
    input  logic [7:0] a,
    input  logic [7:0] b,
    input  logic [7:0] c,
    input  logic [7:0] d,
    output logic [7:0] same,
    output logic [7:0] off,
    output logic [7:0] fwd,
    output logic [7:0] rev
);
  logic [7:0] f[0:3];
  logic [7:0] r[3:0];
  assign f[0] = a;
  assign f[1] = b;
  assign f[2] = c;
  assign f[3] = d;
  assign r = f;
  assign same = f[1];
  assign off = f[2];
  assign fwd = f[i];
  assign rev = r[i];
endmodule
