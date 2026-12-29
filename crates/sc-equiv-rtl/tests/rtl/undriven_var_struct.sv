// Input ports of an unpacked struct, and of an array of them, that nothing is connected to: a
// variable has the initial values of the members (IEEE 1800-2023 7.2.2, 23.3.3.2).
package undriven_var_struct_pkg;
  typedef struct {
    bit [1:0] a = 2'b10;
    bit       b;
  } two_t;
  typedef struct {
    logic [1:0] a = 2'b01;
    logic       b;
  } four_t;
endpackage

module undriven_var_struct_leaf
  import undriven_var_struct_pkg::*;
(
    input  var two_t        s,
    input  var four_t       m [2],
    output logic      [2:0] ys,
    output logic      [2:0] ym
);
  assign ys = {s.a, s.b};
  assign ym = {m[1].a, m[1].b};
endmodule

module undriven_var_struct (
    output logic [2:0] ys,
    output logic [2:0] ym
);
  undriven_var_struct_leaf u (
      .s(),
      .m(),
      .ys,
      .ym
  );
endmodule
