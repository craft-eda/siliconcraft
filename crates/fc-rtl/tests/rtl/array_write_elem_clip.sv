// Windows of an element at a computed index that lie partly or wholly outside the element: only
// the bits inside are written (IEEE 1800-2023 11.5.1).
module array_write_elem_clip (
    input  logic        a,
    input  logic [11:0] v,
    output logic [7:0]  o0,
    output logic [7:0]  o1
);
  logic [7:0] mem[2];
  always_comb begin
    mem[0] = '0;
    mem[1] = '0;
    for (int i = 0; i < 3; i++) mem[a][i*6+:4] = v[i*4+:4];
  end
  assign o0 = mem[0];
  assign o1 = mem[1];
endmodule
