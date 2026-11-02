// The source of `opt_enum_conv` read with the compat mode vcs (`opt_enum_conv_vcs.options.json`).
// slang accepts the implicit conversion, and the worker says so with a note.
module opt_enum_conv_vcs (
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
