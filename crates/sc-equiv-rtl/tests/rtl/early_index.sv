// Reads of a variable whose other bits the block assigns later. The index reads loop variables
// after their loop, where each has one value, so it is a constant (IEEE 1800-2023 10.4.1).
module early_index #(
  parameter int unsigned W = 5
) (
  input  logic [W-1:0] x,
  input  logic [W-1:0] y,
  output logic [W-1:0] z,
  output logic [3:0]   p
);
  logic [W*W-1:0] s;
  integer i, j;
  always_comb begin
    for (i = 0; i < W; i++) begin : outer
      s[W*i] = x[0] & y[i];
      for (j = 1; j <= i; j++) begin : inner
        s[W*i+j] = (x[j] & y[i-j]) ^ s[W*i+j-1];
      end
      z[i] = s[W*i+j-1];
    end
  end

  logic [7:0] t;
  int k;
  always_comb begin
    k = 2;
    t[3:0] = x[3:0];
    p = t[k-:2] + t[k-1 +: 2];
    k = 6;
    t[7:4] = y[3:0];
    if (t[k]) p[3] = t[k-1];
  end
endmodule
