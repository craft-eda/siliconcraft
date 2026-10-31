// As array_scale_d16, with elements of 32 bits.
module array_scale_d16w32 (
    input  logic [3:0] i,
    input  logic [31:0] v,
    output logic [31:0] u,
    output logic [31:0] p
);
  logic [31:0] mem[16];
  logic [15:0][31:0] rows;
  always_comb begin
    for (int k = 0; k < 16; k++) begin
      mem[k]  = 32'(k);
      rows[k] = 32'(k);
    end
    mem[i]  = v;
    rows[i] = v;
  end
  assign u = mem[3];
  assign p = rows[3];
endmodule
