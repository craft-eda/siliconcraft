// A type the mapping does not read: the refusal names the expression that reads it, since a
// type has no position of its own.
module comb_type_refused (
    input  logic [3:0] a,
    output logic [3:0] y
);
  typedef union {
    logic [3:0] p;
    logic [3:0] q;
  } u_t;
  always_comb begin
    u_t u;
    u.p = a;
    y = u.q;
  end
endmodule
