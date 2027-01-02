// A type parameter (IEEE 1800-2023 6.20.3): the parameter carries no hardware, and a signal
// declared with it has the type the instance gives. `inner` keeps the default `logic`, `wide`
// overrides it with a 4-bit vector.
module hier_type_param_leaf #(
  parameter type T = logic
) (
  input  T a,
  output T y
);
  T t;
  assign t = ~a;
  assign y = t;
endmodule

module hier_type_param (
  input  logic       a,
  input  logic [3:0] b,
  output logic       y,
  output logic [3:0] z
);
  hier_type_param_leaf inner (.a(a), .y(y));
  hier_type_param_leaf #(.T(logic [3:0])) wide (.a(b), .y(z));
endmodule
