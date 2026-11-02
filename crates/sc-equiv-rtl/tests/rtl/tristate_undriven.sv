// A net with undriven bits reads x in logic (IEEE 1364.1-2002 5.4) and compares its enable as an
// output.
module tristate_undriven (
    input  logic [3:0] a,
    output wire  [7:0] w,
    output logic [7:0] y
);
  assign w[3:0] = a;
  assign y = w + 1;
endmodule
