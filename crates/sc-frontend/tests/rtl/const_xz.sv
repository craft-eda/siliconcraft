// Constants with unknown and high-impedance bits, unbased unsized fills, wide constants.
module const_xz (
    input  logic [7:0]  a,
    output logic [7:0]  k_x,
    output logic [7:0]  k_z,
    output logic [7:0]  k_mix,
    output logic [7:0]  fill0,
    output logic [7:0]  fill1,
    output logic [7:0]  fillx,
    output logic [7:0]  fillz,
    output logic [71:0] wide,
    output logic [7:0]  dec,
    output logic signed [7:0] neg
);
  assign k_x = 8'bxxxx_0101;
  assign k_z = 8'bzzzz_1010;
  assign k_mix = 8'b1x0z_1x0z;
  assign fill0 = '0;
  assign fill1 = '1;
  assign fillx = 'x;
  assign fillz = 'z;
  assign wide = 72'hdead_beef_0123_4567_89;
  assign dec = 8'd200;
  assign neg = -8'sd5;
endmodule
