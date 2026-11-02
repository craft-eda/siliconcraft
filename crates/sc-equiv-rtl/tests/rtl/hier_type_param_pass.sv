// A type parameter passed on (IEEE 1800-2023 6.20.3): `mid` holds its parameter `T` in a
// struct typedef and gives the struct to `leaf` as its parameter `U`. The struct reaches
// `leaf` first, inside the body of `mid`. `top` gives `mid` a 3-bit `T`, so the struct and
// the ports of `leaf` are 4 bits wide.
module hier_type_param_pass_leaf #(
  parameter type U = logic
) (
  input  U a,
  output U y
);
  assign y = ~a;
endmodule

module hier_type_param_pass_mid #(
  parameter type T = logic
) (
  input  logic [3:0] a,
  output logic [3:0] y
);
  typedef struct packed {
    T     data;
    logic flag;
  } s_t;
  s_t si, so;
  assign si = a;
  hier_type_param_pass_leaf #(.U(s_t)) leaf (.a(si), .y(so));
  assign y = so;
endmodule

module hier_type_param_pass (
  input  logic [3:0] a,
  output logic [3:0] y
);
  hier_type_param_pass_mid #(.T(logic [2:0])) mid (.a(a), .y(y));
endmodule
