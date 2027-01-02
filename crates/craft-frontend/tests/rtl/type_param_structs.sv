// Two packages declare a struct type with the same name and different member widths. A parent
// forwards each to `leaf`, whose type parameter is then named `T` for both.
package pa;
  typedef struct packed {
    logic [3:0] f;
  } s_t;
endpackage

package pb;
  typedef struct packed {
    logic [7:0] f;
  } s_t;
endpackage

module leaf #(
    parameter type T = logic
) (
    input  T d,
    output T q
);
  assign q = d;
endmodule

module mid #(
    parameter type T = logic
) (
    input  T d,
    output T q
);
  leaf #(.T(T)) u (.d(d), .q(q));
endmodule

module type_param_structs (
    input  pa::s_t a,
    output pa::s_t ya,
    input  pb::s_t b,
    output pb::s_t yb
);
  mid #(.T(pa::s_t)) ma (.d(a), .q(ya));
  mid #(.T(pb::s_t)) mb (.d(b), .q(yb));
endmodule
