// The base of a power takes the type of the expression (IEEE 1800-2023 11.6.1 and 11.8.2), the
// exponent has its own. `ref_*` writes the extension out. A module of its own, because the
// equivalence check of the frontend takes no power of a signal.
module sign_ext_power (
  input logic [2:0] a,
  input logic [4:0] c,
  output logic [4:0] dut_pow, ref_pow,
  output logic [4:0] dut_s_pow, ref_s_pow
);
  wire signed [2:0] s = a;
  wire signed [4:0] t = c;
  wire [4:0] zx = {2'b00, a};
  wire [4:0] sx = {a[2], a[2], a};
  assign dut_pow = (s ** 2) + c;
  assign ref_pow = zx * zx + c;
  assign dut_s_pow = (s ** 3) + t;
  assign ref_s_pow = sx * sx * sx + c;
endmodule
