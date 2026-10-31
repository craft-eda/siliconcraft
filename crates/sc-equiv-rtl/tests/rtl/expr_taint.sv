// Values that may be x (a division, a wire that nothing proves defined), two-state selects,
// bit-count functions and a vector with a huge bound.
module expr_taint (
  input  logic [7:0] a,
  input  logic [7:0] b,
  input  logic [3:0] i4,
  input  int ii,
  input  bit [7:0] bv,
  input  logic [7:0] lv,
  input  bit [7:0] ba,
  input  bit [7:0] bb,
  input  int ia,
  input  int ib,
  input  logic [1000000001:1000000000] hb,
  output int y1, y2,
  output logic [3:0] c1, c2,
  output bit s_bit,
  output bit [3:0] s_part, s_neg,
  output bit s_c,
  output bit [3:0] s_pc,
  output bit s_xi,
  output logic l_bit,
  output logic h_bit,
  output bit [7:0] d_var, d_const, m_var, m_const, d_zero,
  output int i_var, i_const
);
  logic [7:0] w1, w2;
  logic [2:0] xi;
  assign y1 = int'(w1);
  assign w1 = a / b;
  assign w2 = a / b;
  assign y2 = int'(w2);
  assign c1 = $countones(w1);
  assign c2 = $countones(a);
  assign s_bit = bv[i4];
  assign s_part = bv[i4 +: 4];
  assign s_neg = bv[ii +: 4];
  assign s_c = bv[9];
  assign s_pc = bv[9:6];
  assign xi = a / b;
  assign s_xi = bv[xi];
  assign l_bit = lv[i4];
  assign h_bit = hb[i4];
  assign d_var = ba / bb;
  assign d_const = ba / 8'd3;
  assign m_var = ba % bb;
  assign m_const = ba % 8'd3;
  assign d_zero = ba / 8'd0;
  assign i_var = ia / ib;
  assign i_const = ia / 3;
endmodule
