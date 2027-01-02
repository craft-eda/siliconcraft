// Two instances with the same type parameter (IEEE 1800-2023 6.20.3): slang writes the body
// once and the second instance links to it, while the port connections of the second
// instance name an alias of the parameter that the body does not hold.
module hier_type_param_shared_leaf #(
  parameter type T = logic
) (
  input  T a,
  output T y
);
  assign y = ~a;
endmodule

module hier_type_param_shared (
  input  logic [2:0] a,
  input  logic [2:0] b,
  output logic [2:0] y,
  output logic [2:0] z
);
  hier_type_param_shared_leaf #(.T(logic [2:0])) one (.a(a), .y(y));
  hier_type_param_shared_leaf #(.T(logic [2:0])) two (.a(b), .y(z));
endmodule
