// A read through a computed index of an unpacked array and of a packed array of
// 16 rows of 32 bits: one select over the rows.
module array_rscale_d16w32 (
    input  logic [3:0] i,
    input  logic [31:0] mem [16],
    input  logic [15:0][31:0] rows,
    output logic [31:0] u,
    output logic [31:0] p
);
  assign u = mem[i];
  assign p = rows[i];
endmodule
