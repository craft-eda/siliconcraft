// One continuous assignment per unary and binary operator of IEEE 1800-2023 11.4 on unsigned
// vectors (all operands the width of the result), and the conditional operator (11.4.11).
module expr_ops (
  input  logic [7:0] a,
  input  logic [7:0] b,
  input  logic [2:0] sh,
  input  logic [3:0] w4,
  output logic [7:0] o_add, o_sub, o_mul, o_div, o_mod,
  output logic [7:0] o_and, o_or, o_xor, o_xnor, o_shl, o_shr, o_ashr, o_neg, o_not, o_plus,
  output logic o_eq, o_ne, o_ceq, o_cne, o_lt, o_le, o_gt, o_ge, o_weq, o_wne,
  output logic o_lnot, o_land, o_lor, o_limp, o_leqv,
  output logic o_rand, o_ror, o_rxor, o_rnand, o_rnor, o_rxnor,
  output logic [7:0] o_cond, o_cond_wide
);
  assign o_add = a + b;
  assign o_sub = a - b;
  assign o_mul = a * b;
  assign o_div = a / b;
  assign o_mod = a % b;
  assign o_and = a & b;
  assign o_or = a | b;
  assign o_xor = a ^ b;
  assign o_xnor = a ~^ b;
  assign o_shl = a << sh;
  assign o_shr = a >> sh;
  assign o_ashr = a >>> sh;
  assign o_neg = -a;
  assign o_not = ~a;
  assign o_plus = +a;
  assign o_eq = a == b;
  assign o_ne = a != b;
  assign o_ceq = a === b;
  assign o_cne = a !== b;
  assign o_lt = a < b;
  assign o_le = a <= b;
  assign o_gt = a > b;
  assign o_ge = a >= b;
  assign o_weq = a ==? 8'b10xx01zz;
  assign o_wne = a !=? 8'b10xx01zz;
  assign o_lnot = !a;
  assign o_land = a && b;
  assign o_lor = a || b;
  assign o_limp = a -> w4;
  assign o_leqv = a <-> w4;
  assign o_rand = &a;
  assign o_ror = |a;
  assign o_rxor = ^a;
  assign o_rnand = ~&a;
  assign o_rnor = ~|a;
  assign o_rxnor = ~^a;
  assign o_cond = a[0] ? a : b;
  assign o_cond_wide = w4 ? a : b;
endmodule
