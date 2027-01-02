// Types that a package declares as type parameters (`localparam type`, IEEE 1800-2023 6.20.3 and
// 26.2): two packages use one name for types of different widths, and a type is built from others.
package type_pkg_a;
  localparam int unsigned W = 3;
  localparam type id_t = logic [W-1:0];
  localparam type pair_t = struct packed { id_t hi; id_t lo; };
  typedef struct packed { id_t id; logic v; } req_t;
endpackage

package type_pkg_b;
  localparam type id_t = logic signed [4:0];
  typedef struct packed { id_t id; logic v; } req_t;
endpackage

module type_pkg_leaf #(
  parameter type T = logic
) (
  input  T a,
  output T y
);
  assign y = ~a;
endmodule

module type_pkg_param
  import type_pkg_a::*;
(
  input  id_t                 a,
  input  type_pkg_b::id_t     b,
  input  req_t                r,
  input  type_pkg_b::req_t    s,
  output pair_t               y_pair,
  output logic [7:0]          y_ext,
  output id_t [1:0]           y_arr,
  output logic [3:0]          y_req,
  output logic [6:0]          y_sgn,
  output type_pkg_b::id_t     y_leaf
);
  pair_t p;
  always_comb begin
    p.hi = a;
    p.lo = r.id;
    y_pair = p;
  end
  // `type_pkg_b::id_t` is signed: it is sign-extended.
  assign y_ext = 8'(b);
  assign y_arr = '{r.id, a};
  assign y_req = {r.v, id_t'(s.id)};
  assign y_sgn = s.id + b;
  type_pkg_leaf #(.T(type_pkg_b::id_t)) u (.a(b), .y(y_leaf));
endmodule
