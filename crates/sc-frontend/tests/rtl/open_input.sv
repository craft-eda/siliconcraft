// Input ports that nothing is connected to. A variable holds the default initial value of its
// type (IEEE 1800-2023 23.3.3.2, Table 6-7 and 7.2.2): 0 for two-state bits, x for four-state
// bits, and the initial value of a struct member that has one. A net floats.
package open_input_pkg;
  typedef struct packed { bit [1:0] a; bit b; } two_t;
  typedef struct { bit [1:0] a; logic [1:0] b; } mixed_t;
  typedef struct { bit [1:0] a = 2'b10; bit b; } init_t;
endpackage

module open_input_leaf import open_input_pkg::*; (
  input var bit [1:0] v,
  input var int n,
  input var two_t s,
  input var bit [1:0] u [2],
  input var mixed_t m,
  input var init_t i,
  input var logic [1:0] x,
  input wire logic [1:0] w,
  input logic [1:0] plain,
  output logic [1:0] y_v, y_x, y_w, y_plain,
  output logic y_n,
  output logic [2:0] y_s, y_i,
  output logic [3:0] y_u, y_m
);
  assign y_v = v;
  assign y_n = n == 0;
  assign y_s = s;
  assign y_u = {u[1], u[0]};
  assign y_m = {m.a, m.b};
  assign y_i = {i.a, i.b};
  assign y_x = x;
  assign y_w = w;
  assign y_plain = plain;
endmodule

module open_input (
  output logic [1:0] y_v, y_x, y_w, y_plain,
  output logic y_n,
  output logic [2:0] y_s, y_i,
  output logic [3:0] y_u, y_m
);
  // One is written as open, the others are left out.
  open_input_leaf u_leaf (
    .v(), .y_v, .y_x, .y_w, .y_plain, .y_n, .y_s, .y_i, .y_u, .y_m
  );
endmodule
