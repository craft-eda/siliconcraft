// The sign of predefined integer types and of a packed struct (IEEE 1800-2023 6.11.3, 7.2.1).
typedef struct packed signed { logic [3:0] hi; logic [3:0] lo; } sst_t;
module expr_signed (
  input  sst_t ss,
  input  int unsigned u,
  input  int i,
  output logic [15:0] o_sext,
  output logic [63:0] o_uw,
  output logic [63:0] o_iw,
  output logic o_ucmp,
  output logic o_scmp
);
  assign o_sext = ss;
  assign o_uw = u;
  assign o_iw = i;
  assign o_ucmp = u > i;
  assign o_scmp = i > 32'sd1;
endmodule
