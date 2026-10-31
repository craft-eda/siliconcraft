// Signed and unsigned integral types, and an explicit and an implicit conversion
// (IEEE 1800-2023 6.11, 6.24, 11.8).
module read_conv (
  input  int          a,
  input  int unsigned b,
  input  logic [7:0]  c,
  output logic [15:0] d,
  output int          e,
  output int unsigned f
);
  typedef struct packed signed { logic [3:0] x; } s_t;
  typedef struct packed { logic [3:0] y; } u_t;
  s_t s;
  u_t u;
  assign s = s_t'(4'd3);
  assign u = u_t'(4'd3);
  assign d = {c, 8'(a)};
  assign e = c;
  assign f = b;
endmodule
