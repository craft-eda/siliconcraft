// Partial writes, a write through an index (IEEE 1800-2023 11.5.1).
module comb_part (
  input logic [1:0] i, input logic [2:0] j, input logic c, input logic [3:0] a,
  output logic [3:0] p, v, w, h
);
  always_comb begin
    p = 4'd0;
    p[3:2] = a[1:0];
    p[0] = c;
  end
  always_comb begin
    v = 4'd0;
    v[i] = c;
  end
  // out of range for i >= 4 cannot happen on 2 bits; j is 3 bits over a 4 bit vector
  always_comb begin
    w = 4'd0;
    w[j] = 1'b1;
  end
  always_comb begin
    h = 4'd0;
    h[j +: 2] = 2'b11;
  end
endmodule
