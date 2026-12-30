// A part select against the declared direction in a process: the error of
// `reversed_select_assign`.
module reversed_select_comb (
    input  logic [3:0] x,
    output logic [3:0] y
);
  always_comb y = x[0:3];
endmodule
