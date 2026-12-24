// The extension of an operand in statements and subroutines (IEEE 1800-2023 11.8.2 and 11.8.3):
// compound assignments, case items, loops, arguments and returned values, enum and struct
// members. Every `dut_*` has a `ref_*` that writes the extension out.
module sign_ext_proc (
  input logic [2:0] a,
  input logic [4:0] c,
  output logic [4:0] dut_add_eq, ref_add_eq,
  output logic [7:0] dut_add_eq_sum, ref_add_eq_sum,
  output logic [4:0] dut_mul_eq, ref_mul_eq,
  output logic [4:0] dut_shr_eq, ref_shr_eq,
  output logic signed [2:0] dut_div_eq, ref_div_eq,
  output logic signed [2:0] dut_mod_eq, ref_mod_eq,
  output logic signed [2:0] dut_ashr_eq, ref_ashr_eq,
  output logic signed [4:0] dut_s_add_eq, ref_s_add_eq,
  output logic signed [2:0] dut_s_div_eq, ref_s_div_eq,
  output logic [1:0] dut_case, ref_case,
  output logic [1:0] dut_case_const, ref_case_const,
  output logic [1:0] dut_case_sel, ref_case_sel,
  output logic [1:0] dut_s_case, ref_s_case,
  output logic [1:0] dut_casez, ref_casez,
  output logic [1:0] dut_case_inside, ref_case_inside,
  output logic dut_if, ref_if,
  output logic [4:0] dut_loop, ref_loop,
  output logic [4:0] dut_loop_const, ref_loop_const,
  output logic [4:0] dut_arg_s, ref_arg_s,
  output logic [4:0] dut_arg_u, ref_arg_u,
  output logic [4:0] dut_arg_expr, ref_arg_expr,
  output logic [4:0] dut_ret_s, ref_ret_s,
  output logic [4:0] dut_ret_expr, ref_ret_expr,
  output logic [4:0] dut_out_arg, ref_out_arg,
  output logic [4:0] dut_enum, ref_enum,
  output logic [4:0] dut_enum_name, ref_enum_name,
  output logic [4:0] dut_member, ref_member,
  output logic [4:0] dut_struct, ref_struct,
  output logic [4:0] dut_elem, ref_elem,
  output logic [4:0] dut_s_elem, ref_s_elem,
  output logic [4:0] dut_pattern_s, ref_pattern_s,
  output logic [4:0] dut_pattern_u, ref_pattern_u
);
  typedef enum logic signed [2:0] {Zero = 3'sd0, Minus = -3'sd1, Low = -3'sd4} e_t;
  typedef struct packed {
    logic signed [2:0] f;
    logic [1:0] g;
  } p_t;
  typedef struct packed signed {
    logic h;
    logic [1:0] l;
  } ps_t;
  typedef struct packed {
    logic [4:0] u;
    logic signed [4:0] v;
  } w_t;

  wire signed [2:0] s = a;
  wire signed [4:0] t = c;
  // Not 0, for the divisions.
  wire [4:0] d = c | 5'd1;
  // The two extensions of `a`, written out.
  wire [4:0] zx = {2'b00, a};
  wire [4:0] sx = {a[2], a[2], a};

  always_comb begin
    dut_add_eq = c;
    dut_add_eq += s;
    ref_add_eq = c + zx;
    dut_add_eq_sum = {3'b000, c};
    dut_add_eq_sum += s + t;
    ref_add_eq_sum = {3'b000, c} + {5'b00000, a} + {3'b000, c};
    dut_mul_eq = c;
    dut_mul_eq *= s;
    ref_mul_eq = c * zx;
    dut_shr_eq = c;
    dut_shr_eq >>= s;
    ref_shr_eq = c >> a;
  end

  // The target is the signed operand of an unsigned operation.
  logic [4:0] div_u, mod_u;
  assign div_u = zx / d;
  assign mod_u = zx % d;
  always_comb begin
    dut_div_eq = s;
    dut_div_eq /= d;
    ref_div_eq = div_u[2:0];
    dut_mod_eq = s;
    dut_mod_eq %= d;
    ref_mod_eq = mod_u[2:0];
    // The amount of a shift does not change the sign of the target.
    dut_ashr_eq = s;
    dut_ashr_eq >>>= c[1:0];
    ref_ashr_eq = c[1] ? {a[2], a[2], a[2]} : c[0] ? {a[2], a[2:1]} : a;
  end

  // Signed operands only.
  wire signed [4:0] ss = sx;
  wire signed [4:0] ds = d;
  wire signed [4:0] q_s = ss / ds;
  always_comb begin
    dut_s_add_eq = t;
    dut_s_add_eq += s;
    ref_s_add_eq = c + sx;
    dut_s_div_eq = s;
    dut_s_div_eq /= ds;
    ref_s_div_eq = q_s[2:0];
  end

  always_comb begin
    // The unsigned item makes the compares of the statement unsigned (12.5).
    case (t)
      s: dut_case = 2'd1;
      5'd3: dut_case = 2'd2;
      default: dut_case = 2'd0;
    endcase
    ref_case = c == zx ? 2'd1 : c == 5'd3 ? 2'd2 : 2'd0;
    case (c)
      3'sb101: dut_case_const = 2'd1;
      3'sb011: dut_case_const = 2'd2;
      default: dut_case_const = 2'd0;
    endcase
    ref_case_const = c == 5'b00101 ? 2'd1 : c == 5'b00011 ? 2'd2 : 2'd0;
    case (s)
      5'b00101: dut_case_sel = 2'd1;
      5'b11101: dut_case_sel = 2'd2;
      c: dut_case_sel = 2'd3;
      default: dut_case_sel = 2'd0;
    endcase
    ref_case_sel = a == 3'b101 ? 2'd1 : zx == c ? 2'd3 : 2'd0;
    case (t)
      s: dut_s_case = 2'd1;
      3'sb101: dut_s_case = 2'd2;
      default: dut_s_case = 2'd0;
    endcase
    ref_s_case = c == sx ? 2'd1 : c == 5'b11101 ? 2'd2 : 2'd0;
    casez (s)
      5'b0010?: dut_casez = 2'd1;
      5'b1111?: dut_casez = 2'd2;
      default: dut_casez = 2'd0;
    endcase
    ref_casez = zx[4:1] == 4'b0010 ? 2'd1 : 2'd0;
    case (s) inside
      [5'd4:5'd6]: dut_case_inside = 2'd1;
      c: dut_case_inside = 2'd2;
      default: dut_case_inside = 2'd0;
    endcase
    ref_case_inside = zx >= 5'd4 && zx <= 5'd6 ? 2'd1 : zx == c ? 2'd2 : 2'd0;
  end

  always_comb begin
    if (s - c) dut_if = 1'b1;
    else dut_if = 1'b0;
    ref_if = zx != c;
    dut_loop = 5'd0;
    ref_loop = 5'd0;
    for (int i = 0; i < 3; i++) begin
      if (c[i]) dut_loop = s + dut_loop;
      if (c[i]) ref_loop = zx + ref_loop;
    end
    // The constants of the loop: `i` is -2 and -1, which are 6 and 7 next to an unsigned operand.
    dut_loop_const = 5'd0;
    for (logic signed [2:0] i = 3'sb110; i + 5'd0 < 5'd8 && i != 3'sd0; i++)
      dut_loop_const += i + c;
    ref_loop_const = 5'd13 + c + c;
  end

  function automatic logic [4:0] take_u(input logic [4:0] x);
    return x;
  endfunction
  function automatic logic [4:0] take_s(input logic signed [4:0] x);
    return x;
  endfunction
  function automatic logic [4:0] give(input logic signed [2:0] x);
    return x;
  endfunction
  function automatic logic [4:0] give_expr(input logic signed [2:0] x, input logic [4:0] y);
    give_expr = x ^ y;
  endfunction
  task automatic put(input logic signed [2:0] x, output logic signed [2:0] y);
    y = x;
  endtask

  assign dut_arg_s = take_u(s);
  assign ref_arg_s = sx;
  assign dut_arg_u = take_s(a);
  assign ref_arg_u = zx;
  assign dut_arg_expr = take_s(s + a);
  assign ref_arg_expr = zx + zx;
  assign dut_ret_s = give(a);
  assign ref_ret_s = sx;
  assign dut_ret_expr = give_expr(a, c);
  assign ref_ret_expr = zx ^ c;
  logic signed [2:0] put_y;
  always_comb begin
    put(a, put_y);
    dut_out_arg = put_y;
  end
  assign ref_out_arg = sx;

  e_t e;
  p_t p;
  ps_t ps;
  w_t w;
  logic signed [2:0] mem[2];
  assign e = e_t'(a);
  assign p = {a, 2'b00};
  assign ps = a;
  assign mem[0] = a;
  assign mem[1] = 3'd0;
  assign dut_enum = e + c;
  assign ref_enum = zx + c;
  assign dut_enum_name = c + Low + Minus;
  assign ref_enum_name = c + 5'd11;
  assign dut_member = p.f + c;
  assign ref_member = zx + c;
  assign dut_struct = ps + c;
  assign ref_struct = zx + c;
  // An element of an unpacked array has the type of the array.
  assign dut_elem = mem[0] + c;
  assign ref_elem = zx + c;
  assign dut_s_elem = mem[0] + t;
  assign ref_s_elem = sx + c;
  // Each member of a pattern is an assignment.
  assign w = '{u: s, v: a};
  assign dut_pattern_s = w.u;
  assign ref_pattern_s = sx;
  assign dut_pattern_u = w.v;
  assign ref_pattern_u = zx;
endmodule
