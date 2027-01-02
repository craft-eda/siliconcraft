// Sizing and signedness (IEEE 1800-2023 11.6 to 11.8, 6.24.1, 11.7).
typedef logic [15:0] w16_t;
module expr_sign (
  input  logic [7:0] a,
  input  logic signed [7:0] sa,
  input  logic signed [7:0] sb,
  output logic [15:0] o_mix,
  output logic [15:0] o_assign,
  output logic signed [15:0] o_sassign,
  output logic [15:0] o_cast,
  output logic [15:0] o_sadd,
  output logic o_slt,
  output logic o_ult,
  output logic signed [7:0] o_sashr,
  output logic signed [7:0] o_sdiv,
  output logic signed [7:0] o_smod,
  output logic [15:0] o_signed_fn,
  output logic [15:0] o_unsigned_fn,
  output logic [15:0] o_zext
);
  assign o_mix = sa + a;
  assign o_assign = sa;
  assign o_sassign = sa;
  assign o_cast = w16_t'(sa);
  assign o_sadd = sa + sb;
  assign o_slt = sa < sb;
  assign o_ult = sa < a;
  assign o_sashr = sa >>> 2;
  assign o_sdiv = sa / sb;
  assign o_smod = sa % sb;
  assign o_signed_fn = $signed(a) + sb;
  assign o_unsigned_fn = $unsigned(sa);
  assign o_zext = a;
endmodule
