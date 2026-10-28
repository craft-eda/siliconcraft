// Two instances of `holder` declare the typedef `e_t` with different widths under the same
// path, and pass an array of it and a struct of it as the type parameter of `leaf`. The type parameter of `leaf`
// must tell the two apart: the canonical type of an array still names its element alias.
module leaf #(
    parameter type T = logic
) (
    input  T d,
    output T q
);
  assign q = d;
endmodule

module holder #(
    parameter int unsigned W = 4
) (
    input  logic [2*W-1:0] d,
    output logic [2*W-1:0] q,
    output logic [2*W-1:0] q2
);
  typedef logic [W-1:0] e_t;
  typedef e_t [1:0] arr_t;
  typedef struct packed {
    e_t lo;
    e_t hi;
  } pair_t;
  leaf #(.T(arr_t)) u (
      .d(d),
      .q(q)
  );
  pair_t pd, pq;
  assign pd = d;
  leaf #(.T(pair_t)) v (
      .d(pd),
      .q(pq)
  );
  assign q2 = pq;
endmodule

module type_param_nested (
    input  logic [7:0]  a4,
    output logic [7:0]  y4,
    output logic [7:0]  z4,
    input  logic [15:0] a8,
    output logic [15:0] y8,
    output logic [15:0] z8
);
  holder #(.W(4)) h4 (
      .d(a4),
      .q(y4),
      .q2(z4)
  );
  holder #(.W(8)) h8 (
      .d(a8),
      .q(y8),
      .q2(z8)
  );
endmodule
