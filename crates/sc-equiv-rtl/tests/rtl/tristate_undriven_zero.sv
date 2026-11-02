// As tristate_undriven with the upper bits of the net driven to 0.
module tristate_undriven_zero (
    input  logic [3:0] a,
    output wire  [7:0] w,
    output logic [7:0] y
);
  assign w[3:0] = a;
  assign w[7:4] = 4'b0;
  assign y = w + 1;
endmodule
