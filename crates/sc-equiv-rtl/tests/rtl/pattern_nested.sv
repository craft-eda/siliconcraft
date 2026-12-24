// Patterns whose members are unpacked arrays and structs, and a `default` with x bits over
// two-state and four-state members (IEEE 1800-2023 10.9.1, 10.9.2, 6.11.2).
module pattern_nested (
  input  logic [1:0] a,
  output logic [1:0] y_a0,
  output logic [1:0] y_a1,
  output logic [1:0] y_b0,
  output logic [1:0] y_b1,
  output logic [2:0] y_l,
  output logic [9:0] y_st,
  output logic [3:0] y_two,
  output logic [3:0] y_four
);
  typedef struct {
    logic [1:0] v [2];
    logic [2:0] l;
  } in_t;
  typedef struct {
    in_t        one;
    logic [1:0] w [0:1];
  } out_t;
  out_t o;
  assign o = '{one: '{v: '{a, ~a}, default: 3'b110}, default: 2'b01};
  assign y_a0 = o.one.v[0];
  assign y_a1 = o.one.v[1];
  assign y_b0 = o.w[0];
  assign y_b1 = o.w[1];
  assign y_l  = o.one.l;

  // The default goes down into the unpacked struct.
  typedef struct { logic [3:0] x; logic [2:0] e; logic [2:0] z; } s_t;
  typedef struct { s_t s; logic [1:0] v; } n_t;
  n_t n;
  assign n = '{v: a, default: 3'b101};
  assign y_st = {n.s.x, n.s.e, n.s.z};

  typedef struct packed { bit   [1:0] h; bit   [1:0] l; } two_t;
  typedef struct packed { logic [1:0] h; logic [1:0] l; } four_t;
  two_t  t;
  four_t f;
  assign t = '{h: a, default: 2'bx1};
  assign f = '{h: a, default: 2'bx1};
  assign y_two  = t;
  assign y_four = f;
endmodule
