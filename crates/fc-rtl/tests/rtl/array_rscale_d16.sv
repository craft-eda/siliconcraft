// A read through a computed index of an unpacked array and of a packed array of
// 16 rows of 8 bits: one select over the rows.
module array_rscale_d16 (
    input  logic [3:0] i,
    input  logic [7:0] mem [16],
    input  logic [15:0][7:0] rows,
    output logic [7:0] u,
    output logic [7:0] p
);
  assign u = mem[i];
  assign p = rows[i];
endmodule
