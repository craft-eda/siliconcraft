// The same with a net that nothing drives: the conditional reads x and ends the drive of the net.
module undriven_partial (
    input  logic        c,
    output logic [31:0] y
);
  wire [31:0] un;
  always_comb begin
    y = un;
    if (c) y[3:0] = 4'd5;
  end
endmodule
