// Instances of one module whose type parameter is forwarded from a parent that gets types of
// different widths: the inner module is `leaf` with `T = T` in both parents, and each instance
// needs its own module because the widths differ.
module leaf #(
    parameter type T = logic
) (
    input  T d,
    output T q
);
  assign q = d;
endmodule

module mid #(
    parameter type T = logic
) (
    input  T d,
    output T q
);
  leaf #(.T(T)) u (.d(d), .q(q));
endmodule

module type_param_widths (
    input  logic [7:0]  a8,
    output logic [7:0]  y8,
    input  logic [3:0]  a4,
    output logic [3:0]  y4,
    input  logic [15:0] a16,
    output logic [15:0] y16
);
  typedef logic [7:0] byte_t;
  typedef logic [3:0] nib_t;
  mid #(.T(byte_t)) m8 (.d(a8), .q(y8));
  mid #(.T(nib_t)) m4 (.d(a4), .q(y4));
  mid #(.T(logic [15:0])) m16 (.d(a16), .q(y16));
endmodule
