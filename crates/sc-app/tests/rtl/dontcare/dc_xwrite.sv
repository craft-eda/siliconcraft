// A write of a two-state array at an index that may be x merges into each element; the elements
// that the defined bit of the index excludes keep their value.
module dc_xwrite (
  input  bit e,
  input  bit [1:0] s,
  input  bit [3:0] d,
  output bit [3:0] e0, e1, e2, e3
);
  bit [3:0] mem [4];
  logic [1:0] xi;
  assign xi = {s[1], e ? 1'bx : s[0]};
  always_comb begin
    mem[0] = 4'd1;
    mem[1] = 4'd2;
    mem[2] = 4'd3;
    mem[3] = 4'd4;
    mem[xi] = d;
  end
  assign e0 = mem[0];
  assign e1 = mem[1];
  assign e2 = mem[2];
  assign e3 = mem[3];
endmodule
