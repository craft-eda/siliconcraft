// `$clog2` of a signal is no constant.
module expr_clog2_signal (
    input  logic [7:0] a,
    output logic [7:0] y
);
  assign y = 8'($clog2(a));
endmodule
