// An integral value assigned to an enum variable without a cast. IEEE 1800-2023 6.19.4 allows
// only an enum value (or a cast), so slang reports NoImplicitConversion. The case
// `opt_enum_conv_vcs` reads the same source with the compat mode vcs.
module opt_enum_conv (
    input  logic [1:0] a,
    output logic [1:0] y
);
  typedef enum logic [1:0] {
    A,
    B,
    C,
    D
  } e_t;
  e_t e;
  assign e = a;
  assign y = e;
endmodule
