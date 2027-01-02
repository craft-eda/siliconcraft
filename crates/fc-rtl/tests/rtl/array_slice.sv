// Array slices and whole-array assignment copy element for element, first element to first
// element (IEEE 1800-2023 7.6).
module array_slice (
    input  logic [7:0] a0,
    input  logic [7:0] a1,
    input  logic [7:0] a2,
    input  logic [7:0] a3,
    output logic [7:0] w0,
    output logic [7:0] w1,
    output logic [7:0] w2,
    output logic [7:0] w3,
    output logic [7:0] c0,
    output logic [7:0] c3,
    output logic [7:0] t0
);
  logic [7:0] src[4];
  logic [7:0] dst[4];
  logic [7:0] cp [4];
  logic [7:0] two[2];
  assign src[0] = a0;
  assign src[1] = a1;
  assign src[2] = a2;
  assign src[3] = a3;
  always_comb begin
    dst[0:1] = src[2:3];
    dst[2:3] = src[0:1];
    two = src[1+:2];
  end
  assign cp = src;
  assign w0 = dst[0];
  assign w1 = dst[1];
  assign w2 = dst[2];
  assign w3 = dst[3];
  assign c0 = cp[0];
  assign c3 = cp[3];
  assign t0 = two[0];
endmodule
