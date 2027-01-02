// Constant range and part selects of an element at a computed index, combinational, on an
// ascending element range.
module array_write_elem_range (
    input  logic [1:0] i,
    input  logic [7:0] v,
    output logic [0:7] o0,
    output logic [0:7] o3
);
  logic [0:7] d[4];
  always_comb begin
    for (int k = 0; k < 4; k++) d[k] = '0;
    d[i][0:3] = v[7:4];
    d[i][6-:2] = v[1:0];
  end
  assign o0 = d[0];
  assign o3 = d[3];
endmodule
