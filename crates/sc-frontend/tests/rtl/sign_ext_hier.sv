// The extension of an operand at ports and in parameters (IEEE 1800-2023 23.3.3, 6.20.2, 11.8.2
// and 11.8.3). Every `dut_*` has a `ref_*` that writes the extension out.
module sign_ext_hier (
  input logic [2:0] a,
  input logic [4:0] c,
  output logic [4:0] dut_in_s, ref_in_s,
  output logic [4:0] dut_in_u, ref_in_u,
  output logic [4:0] dut_in_expr, ref_in_expr,
  output logic [4:0] dut_in_op, ref_in_op,
  output logic [4:0] dut_param_from_s, ref_param_from_s,
  output logic [4:0] dut_param_from_u, ref_param_from_u,
  output logic [4:0] dut_param_set, ref_param_set,
  output logic [4:0] dut_param_s, ref_param_s,
  output logic [4:0] dut_param_expr, ref_param_expr,
  output logic [4:0] dut_gen, ref_gen
);
  localparam logic signed [2:0] Neg = 3'sb101;
  // An assignment to a parameter: the sign of the value.
  localparam logic [4:0] FromS = Neg;
  localparam logic signed [4:0] FromU = 3'b101;
  // Inside the value: 11.8.2.
  localparam logic [4:0] Mixed = Neg + 5'd1;
  localparam Untyped = Neg | 5'd0;

  wire signed [2:0] s = a;
  // The two extensions of `a`, written out.
  wire [4:0] zx = {2'b00, a};
  wire [4:0] sx = {a[2], a[2], a};

  logic [4:0] y0, y1, y2, y3, y4, y5, y6;
  sign_ext_hier_u u0 (.i(s), .o(y0));
  sign_ext_hier_s u1 (.i(a), .o(y1));
  sign_ext_hier_u u2 (.i(s ^ a), .o(y2));
  sign_ext_hier_s u3 (.i(s + c), .o(y3));
  sign_ext_hier_u #(.P(Neg)) u4 (.i(c), .o(y4));
  sign_ext_hier_u #(.P(Neg + 5'd2)) u5 (.i(c), .o(y5));
  sign_ext_hier_s #(.P(3'b101)) u6 (.i(c), .o(y6));

  assign dut_in_s = y0;
  assign ref_in_s = sx;
  assign dut_in_u = y1;
  assign ref_in_u = zx;
  assign dut_in_expr = y2;
  assign ref_in_expr = 5'd0;
  assign dut_in_op = y3;
  assign ref_in_op = zx + c;
  assign dut_param_from_s = FromS;
  assign ref_param_from_s = 5'b11101;
  assign dut_param_from_u = FromU;
  assign ref_param_from_u = 5'b00101;
  assign dut_param_set = y4;
  assign ref_param_set = c ^ 5'b11101;
  assign dut_param_s = y6;
  assign ref_param_s = c ^ 5'b00101;
  assign dut_param_expr = y5 ^ Mixed ^ Untyped;
  assign ref_param_expr = c ^ 5'b00111 ^ 5'b00110 ^ 5'b00101;
  // A generate condition: 3'sb101 is 5 next to an unsigned operand.
  if (Neg + 5'd0 == 5'd5) begin : g_zero
    assign dut_gen = c;
  end else begin : g_sign
    assign dut_gen = ~c;
  end
  assign ref_gen = c;
endmodule

module sign_ext_hier_u #(
  parameter logic [4:0] P = 5'd0
) (
  input logic [4:0] i,
  output logic [4:0] o
);
  assign o = i ^ P;
endmodule

module sign_ext_hier_s #(
  parameter logic signed [4:0] P = 5'sd0
) (
  input logic signed [4:0] i,
  output logic [4:0] o
);
  assign o = i ^ P;
endmodule
