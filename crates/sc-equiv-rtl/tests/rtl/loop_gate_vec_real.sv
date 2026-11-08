// Constants that do not decide a logical operator: a 0 on the right of `||` is false, so `pd` is
// `sd`; a constant with an x bit and no 1 bit is neither true nor false (`2'b0x && qe` is x when
// `qe` is true), so the fold leaves it alone. Both feedbacks are loops of bits.
module loop_gate_vec_real (input logic a, input logic b, output logic pd, output logic sd,
                           output logic pe, output logic qe);
  localparam logic [1:0] ZERO2 = 2'b00;
  localparam logic [1:0] ZX = 2'b0x;
  assign sd = a & ~pd;
  assign pd = sd || ZERO2;
  assign qe = b & ~pe;
  assign pe = ZX && qe;
endmodule
