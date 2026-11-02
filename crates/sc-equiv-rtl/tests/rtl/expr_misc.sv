// Constants, parameters, two-state conversion, system functions, concatenation, replication,
// selects, members and the constant conditional operator.
typedef enum logic [1:0] {A, B, C} en_t;
typedef struct packed { logic [3:0] hi; logic [3:0] lo; } st_t;
module expr_misc #(
  parameter int P = 5,
  parameter logic [3:0] Q = 4'b10x1,
  parameter int unsigned U = 3
) (
  input  logic [7:0] a,
  input  logic [7:0] b,
  input  logic [3:0] lg,
  input  logic [3:0] i4,
  input  int i,
  input  logic [0:7] asc,
  input  logic [11:4] off,
  input  logic [3:0][7:0] m,
  input  en_t e,
  input  st_t s,
  input  real r,
  output real ro,
  output logic [3:0] o_x, o_z, o_zop, o_q,
  output bit [3:0] o_two, o_two_var, o_two_taint,
  output bit [7:0] o_two_div,
  output logic [15:0] o_p,
  output logic [3:0] o_cnt, o_oh, o_oh0,
  output logic [7:0] o_repl0,
  output logic [15:0] o_repl,
  output logic [7:0] o_fold1, o_fold0, o_foldx, o_foldp, o_loop,
  output logic [3:0] o_part, o_part_asc, o_up, o_down, o_up_asc, o_bit_c, o_bit_d,
  output logic [7:0] o_el_c, o_el_d, o_oob_c, o_part_oob,
  output logic [3:0] o_hi, o_lo,
  output logic [15:0] o_enum,
  output logic [7:0] o_fill,
  output logic [7:0] o_q_el,
  output logic [1:0] o_off_c, o_off_up,
  output logic o_off_bit,
  output logic [31:0] o_cat
);
  logic [7:0] qv [$];
  assign o_x = 4'b10x1;
  assign o_z = 4'bz0z1;
  assign o_zop = lg & 4'bzz11;
  assign o_q = Q;
  assign o_two = 4'b10x1;
  assign o_two_var = lg;
  assign o_two_taint = lg & 4'b10x1;
  assign o_two_div = a / b;
  assign o_p = P;
  assign o_cnt = $countones(a);
  assign o_oh = $onehot(a);
  assign o_oh0 = $onehot0(a);
  assign o_repl0 = {a, {0{b}}};
  assign o_repl = {2{a}};
  assign o_fold1 = 1'b1 ? a : b;
  assign o_fold0 = 1'b0 ? a : b;
  assign o_foldx = 1'bx ? a : b;
  assign o_foldp = (P == 5) ? a : b;
  assign o_loop = 1'b0 ? o_loop : a;
  assign o_part = a[5:2];
  assign o_part_asc = asc[2:5];
  assign o_up = a[i4 +: 4];
  assign o_down = a[i4 -: 4];
  assign o_up_asc = asc[i4 +: 4];
  assign o_bit_c = a[3];
  assign o_bit_d = a[i4];
  assign o_el_c = m[2];
  assign o_el_d = m[i4[1:0]];
  assign o_oob_c = a[9];
  assign o_part_oob = a[9:6];
  assign o_hi = s.hi;
  assign o_lo = s.lo;
  assign o_enum = e;
  assign o_fill = '1;
  assign ro = r;
  assign o_q_el = qv[0];
  assign o_off_c = off[6:5];
  assign o_off_up = off[i4 +: 2];
  assign o_off_bit = off[i4];
  assign o_cat = {a, b, lg, i4};
endmodule
