// A read through a computed index of an unpacked array and of a packed array of
// 8 rows of 8 bits: one select over the rows.
module array_rscale_d8 (
    input  logic [2:0] i,
    input  logic [7:0] mem [8],
    input  logic [7:0][7:0] rows,
    output logic [7:0] u,
    output logic [7:0] p
);
  assign u = mem[i];
  assign p = rows[i];
endmodule
