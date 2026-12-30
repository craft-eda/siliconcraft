// The select of `reversed_select_assign` with `compat = vcs`: the error is one in every mode.
module reversed_select_vcs (
    input  logic [3:0] x,
    output logic [3:0] y
);
  assign y = x[0:3];
endmodule
