// A write through a computed index into an unpacked array and into a packed array of rows of
// 32 rows: one select for each row.
module array_scale_d32 (
    input  logic [4:0] i,
    input  logic [7:0] v,
    output logic [7:0] u,
    output logic [7:0] p
);
  logic [7:0] mem[32];
  logic [31:0][7:0] rows;
  always_comb begin
    for (int k = 0; k < 32; k++) begin
      mem[k]  = 8'(k);
      rows[k] = 8'(k);
    end
    mem[i]  = v;
    rows[i] = v;
  end
  assign u = mem[3];
  assign p = rows[3];
endmodule
