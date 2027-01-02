// Tables with a descending range, a two-state element type and two dimensions.
module array_rom_shapes (
    input  logic [1:0] i,
    output logic [7:0] a,
    output logic [7:0] b,
    output logic [3:0] d,
    output logic [3:0] e
);
  localparam int R[3:1] = '{10, 20, 30};
  localparam logic [3:0] T[2][3] = '{'{1, 2, 3}, '{4, 5, 6}};
  assign a = 8'(R[3]);
  assign b = 8'(R[1]);
  assign d = T[1][2];
  assign e = T[1][i];
endmodule
