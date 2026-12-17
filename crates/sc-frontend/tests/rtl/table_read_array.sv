// A table of 16 rows read with `r[idx]` (row 15 is 0): the same read as `table_read_case`.
module table_read_array (
    input  logic [7:0]   d0,
    input  logic [7:0]   d1,
    input  logic [7:0]   d2,
    input  logic [7:0]   d3,
    input  logic [7:0]   d4,
    input  logic [7:0]   d5,
    input  logic [7:0]   d6,
    input  logic [7:0]   d7,
    input  logic [7:0]   d8,
    input  logic [7:0]   d9,
    input  logic [7:0]   d10,
    input  logic [7:0]   d11,
    input  logic [7:0]   d12,
    input  logic [7:0]   d13,
    input  logic [7:0]   d14,
    input  logic [3:0]   idx,
    output logic [7:0]   y
);
  logic [7:0] r [0:15];
  assign r[0] = d0;
  assign r[1] = d1;
  assign r[2] = d2;
  assign r[3] = d3;
  assign r[4] = d4;
  assign r[5] = d5;
  assign r[6] = d6;
  assign r[7] = d7;
  assign r[8] = d8;
  assign r[9] = d9;
  assign r[10] = d10;
  assign r[11] = d11;
  assign r[12] = d12;
  assign r[13] = d13;
  assign r[14] = d14;
  assign r[15] = 8'd0;
  assign y = r[idx];
endmodule
