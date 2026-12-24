// The single-cycle multiplier of ibex alone, H bits a half.
module mac #(parameter int H = 16) (
  input  logic [2*H-1:0] a, b,
  input  logic [1:0] mode,
  input  logic high,
  input  logic [2*H+1:0] acc,
  output logic [2*H+1:0] y);
  logic sa, sb;
  logic signed [2*H+1:0] m2, m3;
  logic [2*H-1:0] m1;
  logic [2*H+1:0] s1, s2, s3;
  logic signed [2*H+2:0] sum;
  logic [H-1:0] bm;
  assign sa = mode[0] & a[2*H-1];
  assign sb = mode[1] & b[2*H-1];
  assign m1 = a[H-1:0] * b[H-1:0];
  assign m2 = $signed({1'b0, a[H-1:0]}) * $signed({sb, b[2*H-1:H]});
  assign bm = high ? b[2*H-1:H] : b[H-1:0];
  assign m3 = $signed({sa, a[2*H-1:H]}) * $signed({high & sb, bm});
  assign s1 = high ? '0 : {{(H+2){1'b0}}, m1[2*H-1:H]};
  assign s2 = high ? {{H{(mode != 0) & acc[2*H+1]}}, acc[2*H+1:H]} : m2;
  assign s3 = m3;
  assign sum = $signed(s1) + $signed(s2) + $signed(s3);
  assign y = sum[2*H+1:0];
endmodule
