// A typedef enum declared in a module body (IEEE 1800-2023 6.19): the type, its values and the
// alias carry no hardware; the values are constants of the body.
module hier_enum_decl (
  input logic [1:0] a,
  output logic y
);
  typedef enum logic [1:0] {
    S_A = 2'd1,
    S_B = 2'd2
  } state_e;
  state_e s;
  assign s = state_e'(a);
  assign y = (s == S_B);
endmodule
