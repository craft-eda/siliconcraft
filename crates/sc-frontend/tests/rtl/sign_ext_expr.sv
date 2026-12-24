// The extension of an operand inside an expression (IEEE 1800-2023 11.8.1 and 11.8.2): one
// unsigned operand makes the expression unsigned, so a signed operand is extended with zeros.
// Every `dut_*` has a `ref_*` that writes the extension out and has only operands of one width
// and one sign.
module sign_ext_expr (
  input logic [2:0] a,
  input logic [4:0] c,
  output logic [4:0] dut_add, ref_add,
  output logic [4:0] dut_add_r, ref_add_r,
  output logic [4:0] dut_sub, ref_sub,
  output logic [4:0] dut_mul, ref_mul,
  output logic [4:0] dut_div, ref_div,
  output logic [4:0] dut_mod, ref_mod,
  output logic [4:0] dut_and, ref_and,
  output logic [4:0] dut_or, ref_or,
  output logic [4:0] dut_xor, ref_xor,
  output logic [4:0] dut_xnor, ref_xnor,
  output logic [6:0] dut_cmp, ref_cmp,
  output logic [1:0] dut_wild, ref_wild,
  output logic [4:0] dut_cond, ref_cond,
  output logic [4:0] dut_cond_dead, ref_cond_dead,
  output logic [4:0] dut_neg, ref_neg,
  output logic [4:0] dut_not, ref_not,
  output logic [4:0] dut_nested, ref_nested,
  output logic [4:0] dut_cmp_inner, ref_cmp_inner,
  output logic [4:0] dut_shl, ref_shl,
  output logic [4:0] dut_shr, ref_shr,
  output logic [4:0] dut_ashr, ref_ashr,
  output logic [4:0] dut_shamt, ref_shamt,
  output logic [4:0] dut_concat, ref_concat,
  output logic [4:0] dut_concat_part, ref_concat_part,
  output logic [5:0] dut_repl, ref_repl,
  output logic [4:0] dut_part, ref_part,
  output logic [4:0] dut_lit, ref_lit,
  output logic [4:0] dut_lit_const, ref_lit_const,
  output logic [4:0] dut_param, ref_param,
  output logic [4:0] dut_two_state, ref_two_state,
  output logic [7:0] dut_wide, ref_wide,
  output logic signed [7:0] dut_wide_s, ref_wide_s,
  output logic dut_set, ref_set,
  output logic [7:0] dut_signed_sum, ref_signed_sum,
  // Signed operands only: extended by the sign.
  output logic [4:0] dut_s_add, ref_s_add,
  output logic [4:0] dut_s_mul, ref_s_mul,
  output logic [3:0] dut_s_cmp, ref_s_cmp,
  output logic [4:0] dut_s_cond, ref_s_cond,
  output logic [4:0] dut_s_ashr, ref_s_ashr,
  output logic [7:0] dut_s_wide, ref_s_wide,
  // The sign of the operand decides in an assignment and a cast (11.8.3, 6.24.1).
  output logic [4:0] dut_asg_s, ref_asg_s,
  output logic signed [4:0] dut_asg_u, ref_asg_u,
  output logic signed [4:0] dut_asg_u_expr, ref_asg_u_expr,
  output logic [4:0] dut_cast_s, ref_cast_s,
  output logic [4:0] dut_cast_u, ref_cast_u,
  output logic [4:0] dut_cast_type_s, ref_cast_type_s,
  output logic [4:0] dut_cast_type_u, ref_cast_type_u,
  output logic [4:0] dut_cast_inner, ref_cast_inner,
  output logic [7:0] dut_cast_wide, ref_cast_wide,
  output logic [7:0] dut_cast_twice, ref_cast_twice,
  output logic [4:0] dut_signed_cast, ref_signed_cast,
  output logic [4:0] dut_unsigned_cast, ref_unsigned_cast,
  output logic [4:0] dut_unsigned_fn, ref_unsigned_fn
);
  typedef logic [4:0] u5_t;
  typedef logic signed [4:0] s5_t;

  localparam logic signed [2:0] Neg = 3'sb101;

  wire signed [2:0] s = a;
  wire signed [4:0] t = c;
  // Not 0, for the divisions.
  wire [4:0] d = c | 5'd1;
  bit signed [2:0] b;
  assign b = a;

  // The two extensions of `a`, written out.
  wire [4:0] zx = {2'b00, a};
  wire [4:0] sx = {a[2], a[2], a};
  wire [7:0] zx8 = {5'b00000, a};
  wire [7:0] sx8 = {a[2], a[2], a[2], a[2], a[2], a};

  assign dut_add = $signed(a) + c;
  assign ref_add = zx + c;
  assign dut_add_r = c + s;
  assign ref_add_r = c + zx;
  assign dut_sub = s - c;
  assign ref_sub = zx - c;
  assign dut_mul = $signed(a) * c;
  assign ref_mul = zx * c;
  assign dut_div = s / d;
  assign ref_div = zx / d;
  assign dut_mod = s % d;
  assign ref_mod = zx % d;
  assign dut_and = s & c;
  assign ref_and = zx & c;
  assign dut_or = s | c;
  assign ref_or = zx | c;
  assign dut_xor = s ^ c;
  assign ref_xor = zx ^ c;
  assign dut_xnor = s ~^ c;
  assign ref_xnor = zx ~^ c;
  assign dut_cmp = {$signed(a) < c, s <= c, s > c, s >= c, s == c, s != c, c < s};
  assign ref_cmp = {zx < c, zx <= c, zx > c, zx >= c, zx == c, zx != c, c < zx};
  assign dut_wild = {s ==? 5'b0010?, s !=? 5'b111??};
  assign ref_wild = {zx[4:1] == 4'b0010, zx[4:2] != 3'b111};
  assign dut_cond = c[0] ? s : c;
  assign ref_cond = c[0] ? zx : c;
  // The operand that is never taken still makes the expression unsigned.
  assign dut_cond_dead = 1'b1 ? s : c;
  assign ref_cond_dead = zx;
  assign dut_neg = -s + c;
  assign ref_neg = (5'd0 - zx) + c;
  assign dut_not = ~s | c;
  assign ref_not = ~zx | c;
  assign dut_nested = (s + s) * (c - (s ^ s) - s);
  assign ref_nested = (zx + zx) * (c - zx);
  // The operands of a compare have their own type.
  assign dut_cmp_inner = (s < t) + c;
  assign ref_cmp_inner = {4'b0000, {~sx[4], sx[3:0]} < {~c[4], c[3:0]}} + c;
  assign dut_shl = (s << 1) + c;
  assign ref_shl = {zx[3:0], 1'b0} + c;
  assign dut_shr = (s >> 1) + c;
  assign ref_shr = {1'b0, zx[4:1]} + c;
  // In an unsigned expression `>>>` fills with zeros.
  assign dut_ashr = (s >>> 1) + c;
  assign ref_ashr = {1'b0, zx[4:1]} + c;
  // The amount of a shift is unsigned (11.4.10).
  assign dut_shamt = c >> s;
  assign ref_shamt = c >> a;
  assign dut_concat = {s} + t;
  assign ref_concat = zx + c;
  assign dut_concat_part = {s, 2'b00};
  assign ref_concat_part = {a, 2'b00};
  assign dut_repl = {2{s}} + t;
  assign ref_repl = {a, a} + {1'b0, c};
  // A part select is unsigned, also of the whole vector.
  assign dut_part = s[2:0] + t;
  assign ref_part = zx + c;
  assign dut_lit = 3'sb101 + c;
  assign ref_lit = 5'b00101 + c;
  assign dut_lit_const = 3'sb101 + 5'd16;
  assign ref_lit_const = 5'b10101;
  assign dut_param = Neg + c;
  assign ref_param = 5'b00101 + c;
  assign dut_two_state = b + c;
  assign ref_two_state = zx + c;
  // The width of the target reaches the operands, its sign does not (11.8.3).
  assign dut_wide = s + c;
  assign ref_wide = zx8 + {3'b000, c};
  assign dut_wide_s = s * c;
  assign ref_wide_s = zx8 * {3'b000, c};
  assign dut_set = s inside {c, [5'd6:5'd9]};
  assign ref_set = zx == c || (zx >= 5'd6 && zx <= 5'd9);

  // The sum of two signed operands is extended in one step, by the sign of the whole expression.
  assign dut_signed_sum = (s + t) + {3'b000, c};
  assign ref_signed_sum = zx8 + {3'b000, c} + {3'b000, c};

  assign dut_s_add = $signed(a) + $signed(c);
  assign ref_s_add = sx + c;
  assign dut_s_mul = s * t;
  assign ref_s_mul = sx * c;
  assign dut_s_cmp = {s < t, s <= t, s == t, s inside {t}};
  assign ref_s_cmp = {{~sx[4], sx[3:0]} < {~c[4], c[3:0]},
                      {~sx[4], sx[3:0]} <= {~c[4], c[3:0]}, sx == c, sx == c};
  assign dut_s_cond = c[0] ? s : t;
  assign ref_s_cond = c[0] ? sx : c;
  assign dut_s_ashr = (s >>> 1) + t;
  assign ref_s_ashr = {sx[4], sx[4:1]} + c;
  assign dut_s_wide = s - t;
  assign ref_s_wide = sx8 - {c[4], c[4], c[4], c};

  assign dut_asg_s = s;
  assign ref_asg_s = sx;
  assign dut_asg_u = a;
  assign ref_asg_u = zx;
  assign dut_asg_u_expr = a + 3'd1;
  assign ref_asg_u_expr = zx + 5'd1;
  assign dut_cast_s = 5'(s) + c;
  assign ref_cast_s = sx + c;
  assign dut_cast_u = 5'(a) + t;
  assign ref_cast_u = zx + c;
  assign dut_cast_type_s = u5_t'(s);
  assign ref_cast_type_s = sx;
  assign dut_cast_type_u = s5_t'(a);
  assign ref_cast_type_u = zx;
  // Inside the cast the operands of `^` follow 11.8.2.
  assign dut_cast_inner = 5'(s ^ a);
  assign ref_cast_inner = 5'b00000;
  assign dut_cast_wide = 8'(s + c);
  assign ref_cast_wide = zx8 + {3'b000, c};
  assign dut_cast_twice = 8'(s5_t'(s));
  assign ref_cast_twice = sx8;
  assign dut_signed_cast = signed'(a) + c;
  assign ref_signed_cast = zx + c;
  assign dut_unsigned_cast = unsigned'(s) + t;
  assign ref_unsigned_cast = zx + c;
  assign dut_unsigned_fn = $unsigned(s) + t;
  assign ref_unsigned_fn = zx + c;
endmodule
