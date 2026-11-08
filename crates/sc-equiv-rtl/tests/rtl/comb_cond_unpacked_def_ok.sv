// `?:` over an unpacked struct whose default has defined bits (a member initial value, 7.2.2)
// on a condition the local rule cannot show free of x (an instance output), but that no x
// source reaches: the x reach proves the condition never x, so the `?:` maps.
module comb_cond_unpacked_def_ok_pass (
    input  logic i,
    output logic o
);
  assign o = i;
endmodule

module comb_cond_unpacked_def_ok (
    input  logic       c,
    input  logic [3:0] a,
    input  logic [3:0] b,
    output logic [3:0] y
);
  typedef struct {
    logic [3:0] p = 4'h5;
  } i_t;
  i_t ia, ib, io;
  logic k;
  comb_cond_unpacked_def_ok_pass u (
      .i(c),
      .o(k)
  );
  always_comb begin
    ia.p = a;
    ib.p = b;
  end
  assign io = k ? ia : ib;
  assign y = io.p;
endmodule
